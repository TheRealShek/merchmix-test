use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

use axum::{
    Json, Router,
    extract::{FromRequestParts, State},
    http::{StatusCode, header, request::Parts},
    response::IntoResponse,
    routing::{get, post},
};
use serde::{Deserialize, Serialize};
use sqlx::{FromRow, SqlitePool};
use tokio::sync::Mutex;

use crate::{auth::AuthState, error::ApiError};

#[derive(Clone)]
struct TaskState {
    db: SqlitePool,
    auth: AuthState,
    cache: Arc<Mutex<HashMap<i64, Arc<[Task]>>>>,
}

pub(super) fn routes(db: SqlitePool, auth: AuthState) -> Router {
    Router::new()
        .route("/tasks", post(create).get(list_for_admin))
        .route("/tasks/assign", post(assign))
        .route("/tasks/view-my-tasks", get(view_my_tasks))
        .with_state(TaskState {
            db,
            auth,
            cache: Arc::default(),
        })
}

#[derive(FromRow)]
struct TaskUser {
    id: i64,
    email: String,
    role: String,
}

impl FromRequestParts<TaskState> for TaskUser {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &TaskState) -> Result<Self, ApiError> {
        let id = state
            .auth
            .authenticated_id(&parts.headers)?;

        sqlx::query_as("SELECT id, email, role FROM users WHERE id = ?")
            .bind(id)
            .fetch_optional(&state.db)
            .await
            .map_err(ApiError::internal)?
            .ok_or(ApiError(StatusCode::UNAUTHORIZED, "Account unavailable"))
    }
}

struct Admin(TaskUser);

impl FromRequestParts<TaskState> for Admin {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &TaskState) -> Result<Self, ApiError> {
        let user = TaskUser::from_request_parts(parts, state).await?;
        if user.role != "admin" {
            return Err(ApiError(
                StatusCode::FORBIDDEN,
                "This task action requires an admin account",
            ));
        }
        Ok(Self(user))
    }
}

#[derive(FromRow, Serialize)]
struct Task {
    id: i64,
    title: String,
    description: String,
    status: String,
    priority: String,
    assigned_to: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Priority {
    Low,
    Medium,
    High,
}

impl Priority {
    fn as_str(&self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
        }
    }
}

#[derive(Deserialize)]
struct NewTask {
    title: String,
    #[serde(default)]
    description: String,
    priority: Priority,
}

async fn create(
    State(state): State<TaskState>,
    Admin(admin): Admin,
    Json(task): Json<NewTask>,
) -> Result<impl IntoResponse, ApiError> {
    let title = task
        .title
        .trim();
    if title.is_empty()
        || title
            .chars()
            .count()
            > 200
        || title.contains('\0')
    {
        return Err(ApiError(
            StatusCode::BAD_REQUEST,
            "Title must contain 1 to 200 characters and no null characters",
        ));
    }

    let task: Task = sqlx::query_as(
        "INSERT INTO tasks (title, description, priority, created_by_id)
         VALUES (?, ?, ?, ?)
         RETURNING id, title, description, status, priority, NULL AS assigned_to",
    )
    .bind(title)
    .bind(
        task.description
            .trim(),
    )
    .bind(
        task.priority
            .as_str(),
    )
    .bind(admin.id)
    .fetch_one(&state.db)
    .await
    .map_err(ApiError::internal)?;

    Ok((StatusCode::CREATED, Json(task)))
}

/// Load the admin's task list from SQLite so it survives signing out and reloading.
async fn list_for_admin(
    State(state): State<TaskState>,
    _admin: Admin,
) -> Result<impl IntoResponse, ApiError> {
    let tasks: Vec<Task> = sqlx::query_as(
        "SELECT tasks.id, tasks.title, tasks.description, tasks.status, tasks.priority,
                users.email AS assigned_to
         FROM tasks LEFT JOIN users ON users.id = tasks.assigned_to_id
         ORDER BY tasks.id",
    )
    .fetch_all(&state.db)
    .await
    .map_err(ApiError::internal)?;

    Ok(([(header::CACHE_CONTROL, "no-store")], Json(tasks)))
}

#[derive(Deserialize)]
struct Assignment {
    task_ids: Vec<i64>,
    assigned_to: String,
}

async fn assign(
    State(state): State<TaskState>,
    _admin: Admin,
    Json(assignment): Json<Assignment>,
) -> Result<StatusCode, ApiError> {
    let count = assignment
        .task_ids
        .len();
    if !(1..=100).contains(&count)
        || assignment
            .task_ids
            .iter()
            .any(|&id| id <= 0)
    {
        return Err(ApiError(
            StatusCode::BAD_REQUEST,
            "Send 1 to 100 positive task IDs",
        ));
    }
    if assignment
        .task_ids
        .iter()
        .collect::<HashSet<_>>()
        .len()
        != count
    {
        return Err(ApiError(StatusCode::BAD_REQUEST, "Task IDs must be unique"));
    }

    // Finish the write and invalidation even if the HTTP request is cancelled.
    tokio::spawn(assign_and_invalidate(state, assignment))
        .await
        .map_err(ApiError::internal)??;

    Ok(StatusCode::NO_CONTENT)
}

async fn assign_and_invalidate(state: TaskState, assignment: Assignment) -> Result<(), ApiError> {
    let mut cache = state
        .cache
        .lock()
        .await;
    // Keep reads from repopulating the cache while assignment is still committing.
    let mut tx = state
        .db
        .begin_with("BEGIN IMMEDIATE")
        .await
        .map_err(ApiError::internal)?;

    let email = assignment
        .assigned_to
        .trim()
        .to_ascii_lowercase();
    let assignee: i64 =
        sqlx::query_scalar("SELECT id FROM users WHERE email = ? AND role = 'staff'")
            .bind(email)
            .fetch_optional(&mut *tx)
            .await
            .map_err(ApiError::internal)?
            .ok_or(ApiError(StatusCode::NOT_FOUND, "Staff assignee not found"))?;

    // A reassignment changes the task list for both the old and the new assignee.
    let mut affected = HashSet::from([assignee]);
    for id in assignment.task_ids {
        let previous: Option<i64> =
            sqlx::query_scalar("SELECT assigned_to_id FROM tasks WHERE id = ?")
                .bind(id)
                .fetch_optional(&mut *tx)
                .await
                .map_err(ApiError::internal)?
                .ok_or(ApiError(StatusCode::NOT_FOUND, "Task not found"))?;
        affected.extend(previous);

        sqlx::query("UPDATE tasks SET assigned_to_id = ?, updated_at = unixepoch() WHERE id = ?")
            .bind(assignee)
            .bind(id)
            .execute(&mut *tx)
            .await
            .map_err(ApiError::internal)?;
    }

    tx.commit()
        .await
        .map_err(ApiError::internal)?;
    for id in affected {
        cache.remove(&id);
    }
    Ok(())
}

#[derive(Serialize)]
struct TaskViewer {
    email: String,
    role: String,
}

#[derive(Serialize)]
struct TaskSummary {
    total_assigned_tasks: usize,
}

#[derive(Serialize)]
struct CacheStatus {
    hit: bool,
}

#[derive(Serialize)]
struct MyTasks<'a> {
    user: TaskViewer,
    tasks: &'a [Task],
    summary: TaskSummary,
    cache: CacheStatus,
}

async fn view_my_tasks(
    State(state): State<TaskState>,
    user: TaskUser,
) -> Result<impl IntoResponse, ApiError> {
    // Hold the same lock on a cache miss so a read cannot race with assignment.
    let (tasks, hit) = {
        let mut cache = state
            .cache
            .lock()
            .await;
        if let Some(tasks) = cache.get(&user.id) {
            (Arc::clone(tasks), true)
        } else {
            let tasks: Arc<[Task]> = sqlx::query_as(
                "SELECT tasks.id, tasks.title, tasks.description, tasks.status, tasks.priority,
                        users.email AS assigned_to
                 FROM tasks JOIN users ON users.id = tasks.assigned_to_id
                 WHERE tasks.assigned_to_id = ?
                 ORDER BY CASE tasks.priority
                     WHEN 'high' THEN 0
                     WHEN 'medium' THEN 1
                     ELSE 2
                 END, tasks.id",
            )
            .bind(user.id)
            .fetch_all(&state.db)
            .await
            .map_err(ApiError::internal)?
            .into();

            cache.insert(user.id, Arc::clone(&tasks));
            (tasks, false)
        }
    };

    let result = MyTasks {
        user: TaskViewer {
            email: user.email,
            role: user.role,
        },
        tasks: &tasks,
        summary: TaskSummary {
            total_assigned_tasks: tasks.len(),
        },
        cache: CacheStatus { hit },
    };

    Ok(([(header::CACHE_CONTROL, "no-store")], Json(result)).into_response())
}

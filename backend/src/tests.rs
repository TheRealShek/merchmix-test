use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Request, StatusCode},
};
use jsonwebtoken::{DecodingKey, Validation, decode};
use serde_json::{Value, json};
use sqlx::{SqlitePool, sqlite::SqlitePoolOptions};
use tower::ServiceExt;

use crate::auth::{AuthState, Claims};

const PASSWORD: &str = "integration-test-password";
const SECRET: &[u8] = b"jwt signing key only for integration tests";
const DEV_TOKEN: &str = "dev-token-only-for-integration-tests";

async fn setup() -> (Router, SqlitePool) {
    let db = SqlitePoolOptions::new()
        .max_connections(1)
        .connect("sqlite::memory:")
        .await
        .unwrap();
    sqlx::migrate!()
        .run(&db)
        .await
        .unwrap();

    let state = AuthState::new(
        db.clone(),
        SECRET,
        b"integration code digest key",
        DEV_TOKEN,
        PASSWORD.into(),
        PASSWORD.into(),
    )
    .await
    .unwrap();

    (crate::router(db.clone(), state), db)
}

async fn call(
    app: &Router,
    method: &str,
    path: &str,
    body: Value,
    dev: bool,
) -> (StatusCode, Value) {
    let token = dev.then_some(DEV_TOKEN);
    call_with_token(app, method, path, body, token).await
}

async fn call_with_token(
    app: &Router,
    method: &str,
    path: &str,
    body: Value,
    token: Option<&str>,
) -> (StatusCode, Value) {
    let mut request = Request::builder()
        .method(method)
        .uri(path)
        .header("content-type", "application/json");
    if let Some(token) = token {
        request = request.header("authorization", format!("Bearer {token}"));
    }

    let response = app
        .clone()
        .oneshot(
            request
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let body = to_bytes(response.into_body(), 64 * 1024)
        .await
        .unwrap();
    let body = if body.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&body).unwrap()
    };

    (status, body)
}

async fn start_login(app: &Router, email: &str) -> (Value, Value) {
    let (status, challenge) = call(
        app,
        "POST",
        "/auth/login",
        json!({"email": email, "password": PASSWORD}),
        false,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        challenge
            .as_object()
            .unwrap()
            .len(),
        1
    );
    let id = &challenge["login_challenge_id"];
    assert!(id.is_string());

    let (status, mail) = call(app, "GET", "/dev/email-logs/latest", Value::Null, true).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(mail["email"], email);
    assert_eq!(&mail["login_challenge_id"], id);

    (id.clone(), mail["code"].clone())
}

async fn seed(app: &Router) {
    assert_eq!(
        call(app, "POST", "/seed/users", Value::Null, true)
            .await
            .0,
        StatusCode::NO_CONTENT
    );
}

async fn verify(app: &Router, id: &Value, code: &Value) -> (StatusCode, Value) {
    call(
        app,
        "POST",
        "/auth/verify-2fa",
        json!({"login_challenge_id": id, "code": code}),
        false,
    )
    .await
}

#[tokio::test]
async fn both_roles_require_password_and_single_use_code_before_jwt() {
    let (app, db) = setup().await;

    assert_eq!(
        call(&app, "POST", "/seed/users", Value::Null, false)
            .await
            .0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        call(&app, "GET", "/dev/email-logs/latest", Value::Null, false)
            .await
            .0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        call(&app, "GET", "/dev/email-logs/latest", Value::Null, true)
            .await
            .0,
        StatusCode::NOT_FOUND
    );
    seed(&app).await;
    seed(&app).await;

    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM users")
        .fetch_one(&db)
        .await
        .unwrap();
    assert_eq!(count, 2);
    assert_eq!(
        call(
            &app,
            "POST",
            "/auth/login",
            json!({"email": "admin@example.com", "password": "incorrect"}),
            false
        )
        .await
        .0,
        StatusCode::UNAUTHORIZED
    );

    for (email, role) in [
        ("admin@example.com", "admin"),
        ("jamesbond@example.com", "staff"),
    ] {
        let (id, code) = start_login(&app, email).await;
        assert_eq!(
            verify(&app, &id, &json!("wrong"))
                .await
                .0,
            StatusCode::UNAUTHORIZED
        );

        let (first, second) = tokio::join!(verify(&app, &id, &code), verify(&app, &id, &code));
        let (winner, loser) = if first.0 == StatusCode::OK {
            (first, second)
        } else {
            (second, first)
        };
        assert_eq!(winner.0, StatusCode::OK);
        assert_eq!(loser.0, StatusCode::UNAUTHORIZED);

        let token = winner.1["access_token"]
            .as_str()
            .unwrap();
        let claims = decode::<Claims>(
            token,
            &DecodingKey::from_secret(SECRET),
            &Validation::default(),
        )
        .unwrap()
        .claims;
        let user_id: i64 = sqlx::query_scalar("SELECT id FROM users WHERE email = ?")
            .bind(email)
            .fetch_one(&db)
            .await
            .unwrap();

        assert_eq!(claims.role, role);
        assert_eq!(claims.sub, user_id.to_string());
        assert_eq!(
            verify(&app, &id, &code)
                .await
                .0,
            StatusCode::UNAUTHORIZED
        );
    }
}

#[tokio::test]
async fn challenge_enforces_expiry_and_attempt_limit() {
    let (app, db) = setup().await;
    seed(&app).await;

    let (id, code) = start_login(&app, "admin@example.com").await;
    sqlx::query("UPDATE login_challenges SET expires_at = unixepoch() WHERE id = ?")
        .bind(
            id.as_str()
                .unwrap(),
        )
        .execute(&db)
        .await
        .unwrap();
    assert_eq!(
        verify(&app, &id, &code)
            .await
            .0,
        StatusCode::UNAUTHORIZED
    );

    let (id, code) = start_login(&app, "admin@example.com").await;
    for _ in 0..5 {
        assert_eq!(
            verify(&app, &id, &json!("wrong"))
                .await
                .0,
            StatusCode::UNAUTHORIZED
        );
    }
    assert_eq!(
        verify(&app, &id, &code)
            .await
            .0,
        StatusCode::UNAUTHORIZED
    );
}

async fn sign_in(app: &Router, email: &str) -> String {
    let (id, code) = start_login(app, email).await;
    let (status, result) = verify(app, &id, &code).await;
    assert_eq!(status, StatusCode::OK);

    result["access_token"]
        .as_str()
        .unwrap()
        .to_owned()
}

async fn view_tasks(app: &Router, token: &str, count: usize, hit: bool) -> Value {
    let (status, body) =
        call_with_token(app, "GET", "/tasks/view-my-tasks", Value::Null, Some(token)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["summary"]["total_assigned_tasks"], count);
    assert_eq!(
        body["tasks"]
            .as_array()
            .unwrap()
            .len(),
        count
    );
    assert_eq!(body["cache"]["hit"], hit);

    body
}

#[tokio::test]
async fn admin_assigns_three_and_staff_reads_only_their_cached_tasks() {
    let (app, db) = setup().await;
    seed(&app).await;

    let admin = sign_in(&app, "admin@example.com").await;
    let james = sign_in(&app, "jamesbond@example.com").await;

    for token in [None, Some(DEV_TOKEN), Some("invalid-jwt")] {
        assert_eq!(
            call_with_token(&app, "GET", "/tasks/view-my-tasks", Value::Null, token)
                .await
                .0,
            StatusCode::UNAUTHORIZED
        );
    }

    for title in ["\0", "x\0y"] {
        let (status, _) = call_with_token(
            &app,
            "POST",
            "/tasks",
            json!({"title": title, "priority": "low"}),
            Some(&admin),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }

    let mut ids = Vec::new();
    for (index, priority) in ["low", "high", "medium", "medium", "high"]
        .into_iter()
        .enumerate()
    {
        let (status, task) = call_with_token(
            &app,
            "POST",
            "/tasks",
            json!({"title": format!("Task {}", index + 1), "priority": priority}),
            Some(&admin),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        assert_eq!(task["status"], "todo");
        assert!(task["assigned_to"].is_null());
        ids.push(
            task["id"]
                .as_i64()
                .unwrap(),
        );
    }

    let (status, listed) = call_with_token(&app, "GET", "/tasks", Value::Null, Some(&admin)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        listed
            .as_array()
            .unwrap()
            .len(),
        5
    );
    assert_eq!(
        call_with_token(&app, "GET", "/tasks", Value::Null, Some(&james))
            .await
            .0,
        StatusCode::FORBIDDEN
    );

    let assignment = json!({"task_ids": &ids[..3], "assigned_to": "jamesbond@example.com"});
    for (path, body) in [
        (
            "/tasks",
            json!({"title": "Forbidden task", "priority": "low"}),
        ),
        ("/tasks/assign", assignment.clone()),
    ] {
        let (status, body) = call_with_token(&app, "POST", path, body, Some(&james)).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert!(body["error"].is_string());
    }
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM tasks")
        .fetch_one(&db)
        .await
        .unwrap();
    assert_eq!(count, 5);

    view_tasks(&app, &james, 0, false).await;
    view_tasks(&app, &james, 0, true).await;
    assert_eq!(
        call_with_token(&app, "POST", "/tasks/assign", assignment, Some(&admin))
            .await
            .0,
        StatusCode::NO_CONTENT,
    );

    let result = view_tasks(&app, &james, 3, false).await;
    assert_eq!(
        result["user"],
        json!({"email": "jamesbond@example.com", "role": "staff"})
    );
    for (index, task) in result["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .enumerate()
    {
        assert_eq!(task["id"], [ids[1], ids[2], ids[0]][index]);
        assert_eq!(task["assigned_to"], "jamesbond@example.com");
        assert_eq!(task["priority"], ["high", "medium", "low"][index]);
    }
    let cached = view_tasks(&app, &james, 3, true).await;
    assert_eq!(cached["tasks"], result["tasks"]);
    view_tasks(&app, &admin, 0, false).await;

    sqlx::query(
        "INSERT INTO users (full_name, email, hashed_password, role)
         SELECT 'Other Staff', 'other@example.com', hashed_password, 'staff' FROM users
         WHERE email = 'jamesbond@example.com'",
    )
    .execute(&db)
    .await
    .unwrap();
    let other = sign_in(&app, "other@example.com").await;
    view_tasks(&app, &other, 0, false).await;

    let (status, _) = call_with_token(
        &app,
        "POST",
        "/tasks/assign",
        json!({"task_ids": [ids[0], i64::MAX], "assigned_to": "other@example.com"}),
        Some(&admin),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let assigned_to: i64 = sqlx::query_scalar("SELECT assigned_to_id FROM tasks WHERE id = ?")
        .bind(ids[0])
        .fetch_one(&db)
        .await
        .unwrap();
    let james_id: i64 =
        sqlx::query_scalar("SELECT id FROM users WHERE email = 'jamesbond@example.com'")
            .fetch_one(&db)
            .await
            .unwrap();
    assert_eq!(assigned_to, james_id);
    view_tasks(&app, &other, 0, true).await;

    let (status, _) = call_with_token(
        &app,
        "POST",
        "/tasks/assign",
        json!({"task_ids": [ids[0]], "assigned_to": "other@example.com"}),
        Some(&admin),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let old_assignee = view_tasks(&app, &james, 2, false).await;
    let new_assignee = view_tasks(&app, &other, 1, false).await;
    assert_eq!(old_assignee["tasks"][0]["id"], ids[1]);
    assert_eq!(new_assignee["tasks"][0]["id"], ids[0]);
}

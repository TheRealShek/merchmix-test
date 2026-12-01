use std::sync::{Arc, Mutex};

use argon2::{
    Argon2, PasswordHash, PasswordHasher, PasswordVerifier,
    password_hash::{self, SaltString},
};
use axum::{
    Json,
    extract::State,
    http::{HeaderMap, StatusCode, header},
    response::IntoResponse,
};
use hmac::{Hmac, Mac};
use jsonwebtoken::{Algorithm, DecodingKey, EncodingKey, Header, Validation};
use rand::{Rng, rngs::OsRng};
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use sqlx::SqlitePool;
use tokio::{sync::Semaphore, task};

use crate::error::ApiError;

type CodeMac = Hmac<Sha256>;

const CHALLENGE_SECONDS: i64 = 300;
const MAX_CHALLENGES: i64 = 5;
const MAX_ATTEMPTS: i64 = 5;

#[derive(Clone)]
pub(super) struct AuthState(Arc<AuthData>);

struct AuthData {
    db: SqlitePool,
    jwt_key: EncodingKey,
    jwt_verifier: DecodingKey,
    mac: CodeMac,
    dev_token_digest: [u8; 32],
    admin_hash: String,
    james_hash: String,
    latest_email: Mutex<Option<DevEmail>>,
    password_checks: Arc<Semaphore>,
}

impl AuthState {
    // Hash seed passwords off the async executor so startup does not block other work.
    pub(super) async fn new(
        db: SqlitePool,
        jwt_secret: &[u8],
        code_key: &[u8],
        dev_token: &str,
        admin_password: String,
        james_password: String,
    ) -> Result<Self, ApiError> {
        let mac = CodeMac::new_from_slice(code_key).map_err(ApiError::internal)?;
        let dev_token_digest = keyed(&mac, &[b"dev-token:", dev_token.as_bytes()])
            .finalize()
            .into_bytes()
            .into();
        let (admin_hash, james_hash) = task::spawn_blocking(move || {
            Ok::<_, ApiError>((
                hash_password(&admin_password)?,
                hash_password(&james_password)?,
            ))
        })
        .await
        .map_err(ApiError::internal)??;

        Ok(Self(Arc::new(AuthData {
            db,
            jwt_key: EncodingKey::from_secret(jwt_secret),
            jwt_verifier: DecodingKey::from_secret(jwt_secret),
            mac,
            dev_token_digest,
            admin_hash,
            james_hash,
            latest_email: Mutex::new(None),
            password_checks: Arc::new(Semaphore::new(2)),
        })))
    }

    // The token supplies the user ID. Task permissions come from the current database role.
    pub(super) fn authenticated_id(&self, headers: &HeaderMap) -> Result<i64, ApiError> {
        let unauthorized = || ApiError(StatusCode::UNAUTHORIZED, "Valid bearer token required");
        let token = bearer_token(headers).ok_or_else(unauthorized)?;
        let mut validation = Validation::new(Algorithm::HS256);
        validation.leeway = 0;

        let token = jsonwebtoken::decode::<Claims>(
            token,
            &self
                .0
                .jwt_verifier,
            &validation,
        )
        .map_err(|_| unauthorized())?;
        token
            .claims
            .sub
            .parse()
            .map_err(|_| unauthorized())
    }
}

fn invalid_challenge() -> ApiError {
    ApiError(
        StatusCode::UNAUTHORIZED,
        "Invalid or expired verification challenge",
    )
}

fn hash_password(password: &str) -> Result<String, ApiError> {
    let salt = SaltString::generate(&mut OsRng);
    Argon2::default()
        .hash_password(password.as_bytes(), &salt)
        .map(|hash| hash.to_string())
        .map_err(ApiError::internal)
}

fn keyed(mac: &CodeMac, parts: &[&[u8]]) -> CodeMac {
    let mut mac = mac.clone();
    for part in parts {
        mac.update(part);
    }
    mac
}

fn bearer_token(headers: &HeaderMap) -> Option<&str> {
    let value = headers
        .get(header::AUTHORIZATION)?
        .to_str()
        .ok()?;
    let (scheme, token) = value.split_once(' ')?;
    if !scheme.eq_ignore_ascii_case("Bearer") || token.is_empty() {
        return None;
    }
    Some(token)
}

fn require_dev_token(state: &AuthData, headers: &HeaderMap) -> Result<(), ApiError> {
    let token = bearer_token(headers).unwrap_or_default();

    keyed(&state.mac, &[b"dev-token:", token.as_bytes()])
        .verify_slice(&state.dev_token_digest)
        .map_err(|_| ApiError(StatusCode::UNAUTHORIZED, "Development token required"))
}

pub(super) async fn seed(
    State(state): State<AuthState>,
    headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
    require_dev_token(&state.0, &headers)?;

    sqlx::query(
        "INSERT INTO users (full_name, email, hashed_password, role)
         VALUES ('Admin', 'admin@example.com', ?, 'admin'),
                ('James Bond', 'jamesbond@example.com', ?, 'staff')
         ON CONFLICT(email) DO NOTHING",
    )
    .bind(
        &state
            .0
            .admin_hash,
    )
    .bind(
        &state
            .0
            .james_hash,
    )
    .execute(
        &state
            .0
            .db,
    )
    .await
    .map_err(ApiError::internal)?;

    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
pub(super) struct Credentials {
    email: String,
    password: String,
}

#[derive(Serialize)]
pub(super) struct LoginChallenge {
    login_challenge_id: String,
}

#[derive(Clone, Serialize)]
pub(super) struct DevEmail {
    email: String,
    login_challenge_id: String,
    code: String,
    expires_at: i64,
}

/// Return the most recent unexpired development code to an authorized local operator.
pub(super) async fn latest_email(
    State(state): State<AuthState>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, ApiError> {
    require_dev_token(&state.0, &headers)?;

    let now: i64 = sqlx::query_scalar("SELECT unixepoch()")
        .fetch_one(
            &state
                .0
                .db,
        )
        .await
        .map_err(ApiError::internal)?;
    let email = state
        .0
        .latest_email
        .lock()
        .map_err(|_| ApiError::internal("development email log lock poisoned"))?
        .as_ref()
        .filter(|email| email.expires_at > now)
        .cloned()
        .ok_or(ApiError(
            StatusCode::NOT_FOUND,
            "No current development email",
        ))?;

    Ok(([(header::CACHE_CONTROL, "no-store")], Json(email)))
}

/// Check the password and create a short-lived challenge. The client gets only its ID.
pub(super) async fn login(
    State(state): State<AuthState>,
    Json(credentials): Json<Credentials>,
) -> Result<impl IntoResponse, ApiError> {
    let email = credentials
        .email
        .trim()
        .to_ascii_lowercase();
    let user: Option<(i64, String)> =
        sqlx::query_as("SELECT id, hashed_password FROM users WHERE email = ?")
            .bind(&email)
            .fetch_optional(
                &state
                    .0
                    .db,
            )
            .await
            .map_err(ApiError::internal)?;

    // Check a real hash even for unknown emails to reduce account enumeration through timing.
    let (user_id, hash) = match user {
        Some((id, hash)) => (Some(id), hash),
        None => (
            None,
            state
                .0
                .admin_hash
                .clone(),
        ),
    };
    // Keep the permit until Argon2 finishes, even if the request is cancelled.
    let permit = state
        .0
        .password_checks
        .clone()
        .try_acquire_owned()
        .map_err(|_| ApiError(StatusCode::TOO_MANY_REQUESTS, "Too many login requests"))?;
    let valid = task::spawn_blocking(move || {
        let _permit = permit;
        let hash = PasswordHash::new(&hash).map_err(ApiError::internal)?;
        match Argon2::default().verify_password(
            credentials
                .password
                .as_bytes(),
            &hash,
        ) {
            Ok(()) => Ok(true),
            Err(password_hash::Error::Password) => Ok(false),
            Err(error) => Err(ApiError::internal(error)),
        }
    })
    .await
    .map_err(ApiError::internal)??;

    let user_id = user_id
        .filter(|_| valid)
        .ok_or(ApiError(
            StatusCode::UNAUTHORIZED,
            "Invalid email or password",
        ))?;
    sqlx::query("DELETE FROM login_challenges WHERE user_id = ? AND expires_at <= unixepoch()")
        .bind(user_id)
        .execute(
            &state
                .0
                .db,
        )
        .await
        .map_err(ApiError::internal)?;

    let id = format!("{:032x}", OsRng.r#gen::<u128>());
    let code = format!("{:06}", OsRng.gen_range(0..1_000_000));
    let digest = keyed(
        &state
            .0
            .mac,
        &[b"challenge:", id.as_bytes(), code.as_bytes()],
    )
    .finalize()
    .into_bytes()
    .to_vec();

    let expires_at = sqlx::query_scalar(
        "INSERT INTO login_challenges (id, user_id, code_digest, expires_at)
         SELECT ?, ?, ?, unixepoch() + ?
         WHERE (SELECT count(*) FROM login_challenges WHERE user_id = ? AND expires_at > unixepoch()) < ?
         RETURNING expires_at",
    )
    .bind(&id).bind(user_id).bind(digest).bind(CHALLENGE_SECONDS)
    .bind(user_id).bind(MAX_CHALLENGES)
    .fetch_optional(&state.0.db).await.map_err(ApiError::internal)?
    .ok_or(ApiError(StatusCode::TOO_MANY_REQUESTS, "Too many login challenges"))?;

    *state
        .0
        .latest_email
        .lock()
        .map_err(|_| ApiError::internal("development email log lock poisoned"))? = Some(DevEmail {
        email,
        login_challenge_id: id.clone(),
        code,
        expires_at,
    });

    Ok((
        [(header::CACHE_CONTROL, "no-store")],
        Json(LoginChallenge {
            login_challenge_id: id,
        }),
    ))
}

#[derive(Deserialize)]
pub(super) struct Verification {
    login_challenge_id: String,
    code: String,
}

#[derive(Serialize)]
pub(super) struct Token {
    access_token: String,
}

#[derive(Serialize, Deserialize)]
pub(super) struct Claims {
    pub(super) sub: String,
    pub(super) role: String,
    pub(super) exp: i64,
}

/// Consume a valid code exactly once before issuing an access token.
pub(super) async fn verify(
    State(state): State<AuthState>,
    Json(verification): Json<Verification>,
) -> Result<impl IntoResponse, ApiError> {
    let id = verification.login_challenge_id;
    let challenge: Option<(i64, String, Vec<u8>)> = sqlx::query_as(
        "SELECT users.id, users.role, login_challenges.code_digest
         FROM login_challenges JOIN users ON users.id = login_challenges.user_id
         WHERE login_challenges.id = ? AND expires_at > unixepoch()
           AND used_at IS NULL AND attempts < ?",
    )
    .bind(&id)
    .bind(MAX_ATTEMPTS)
    .fetch_optional(
        &state
            .0
            .db,
    )
    .await
    .map_err(ApiError::internal)?;
    let (user_id, role, digest) = challenge.ok_or_else(invalid_challenge)?;

    let valid = keyed(
        &state
            .0
            .mac,
        &[
            b"challenge:",
            id.as_bytes(),
            verification
                .code
                .as_bytes(),
        ],
    )
    .verify_slice(&digest)
    .is_ok();

    // The guarded write gives concurrent requests a single winner.
    let consumed_at: Option<i64> = sqlx::query_scalar(
        "UPDATE login_challenges
         SET attempts = attempts + 1, used_at = CASE WHEN ? THEN unixepoch() ELSE NULL END
         WHERE id = ? AND expires_at > unixepoch() AND used_at IS NULL AND attempts < ?
         RETURNING used_at",
    )
    .bind(valid)
    .bind(&id)
    .bind(MAX_ATTEMPTS)
    .fetch_optional(
        &state
            .0
            .db,
    )
    .await
    .map_err(ApiError::internal)?
    .flatten();
    let consumed_at = consumed_at.ok_or_else(invalid_challenge)?;

    let claims = Claims {
        sub: user_id.to_string(),
        role,
        exp: consumed_at + 3600,
    };
    let access_token = jsonwebtoken::encode(
        &Header::default(),
        &claims,
        &state
            .0
            .jwt_key,
    )
    .map_err(ApiError::internal)?;

    Ok((
        [(header::CACHE_CONTROL, "no-store")],
        Json(Token { access_token }),
    ))
}

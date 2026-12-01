mod auth;
mod error;
mod tasks;

#[cfg(test)]
mod tests;

use std::{env, error::Error, io, str::FromStr};

use axum::{
    Router,
    routing::{get, post},
};
use sqlx::{
    SqlitePool,
    sqlite::{SqliteConnectOptions, SqlitePoolOptions},
};
use tokio::net::TcpListener;

use auth::AuthState;

fn router(db: SqlitePool, auth: AuthState) -> Router {
    let tasks = tasks::routes(db, auth.clone());
    Router::new()
        .route("/seed/users", post(auth::seed))
        .route("/dev/email-logs/latest", get(auth::latest_email))
        .route("/auth/login", post(auth::login))
        .route("/auth/verify-2fa", post(auth::verify))
        .with_state(auth)
        .merge(tasks)
        .layer(axum::extract::DefaultBodyLimit::max(4096))
}

/// Start the local assessment API on IPv4 loopback.
///
/// # Errors
///
/// Returns an error if configuration, the database, or the listener fails.
pub async fn run() -> Result<(), Box<dyn Error>> {
    let jwt_secret = required_secret("JWT_SECRET")?;
    let code_secret = required_secret("CODE_SECRET")?;
    let dev_token = required_secret("DEV_TOKEN")?;

    if jwt_secret == code_secret || jwt_secret == dev_token || code_secret == dev_token {
        return Err(
            io::Error::other("JWT_SECRET, CODE_SECRET and DEV_TOKEN must be distinct").into(),
        );
    }

    let database_url =
        env::var("DATABASE_URL").unwrap_or_else(|_| "sqlite://merchmix.sqlite".into());
    let db = SqlitePoolOptions::new()
        .connect_with(SqliteConnectOptions::from_str(&database_url)?.create_if_missing(true))
        .await?;
    sqlx::migrate!()
        .run(&db)
        .await?;

    let state = AuthState::new(
        db.clone(),
        jwt_secret.as_bytes(),
        code_secret.as_bytes(),
        &dev_token,
        required_secret("ADMIN_PASSWORD")?,
        required_secret("JAMES_PASSWORD")?,
    )
    .await?;

    let port = env::var("PORT")
        .unwrap_or_else(|_| "3000".into())
        .parse::<u16>()?;
    let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, port)).await?;

    eprintln!(
        "MerchMix API listening on http://{}",
        listener.local_addr()?
    );
    axum::serve(listener, router(db, state)).await?;
    Ok(())
}

fn required_secret(name: &str) -> Result<String, io::Error> {
    let value = env::var(name).map_err(|_| io::Error::other(format!("{name} is required")))?;
    let minimum = if name.ends_with("_PASSWORD") { 12 } else { 32 };

    if value.len() < minimum {
        return Err(io::Error::other(format!(
            "{name} must be at least {minimum} bytes"
        )));
    }
    Ok(value)
}

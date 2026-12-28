//! Activity log: recent actions and errors, shown in the admin UI under "Activity".
//!
//! Entries are best effort: writing one never fails the action that is being logged.
//! Only the most recent [`KEEP`] entries are kept.

use axum::extract::{Request, State};
use axum::middleware::Next;
use axum::response::Response;
use serde::Serialize;
use sqlx::{FromRow, SqlitePool};

use crate::state::AppState;
use crate::util::now;

/// Number of entries kept; older ones are pruned on insert.
const KEEP: i64 = 5000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Info,
    Warn,
    Error,
}

impl Level {
    fn as_str(self) -> &'static str {
        match self {
            Level::Info => "info",
            Level::Warn => "warn",
            Level::Error => "error",
        }
    }
}

#[derive(Debug, Serialize, FromRow)]
pub struct Entry {
    pub id: i64,
    pub created_at: String,
    pub level: String,
    pub category: String,
    pub actor: Option<String>,
    pub message: String,
}

/// Records an entry and mirrors it to the server log.
pub async fn log(pool: &SqlitePool, level: Level, category: &str, actor: Option<&str>, message: impl Into<String>) {
    let message: String = message.into();
    match level {
        Level::Info => tracing::info!(category, actor, "{message}"),
        Level::Warn => tracing::warn!(category, actor, "{message}"),
        Level::Error => tracing::error!(category, actor, "{message}"),
    }
    let message: String = message.chars().take(4000).collect();
    let res = sqlx::query("INSERT INTO activity_log (created_at, level, category, actor, message) VALUES (?, ?, ?, ?, ?)")
        .bind(now())
        .bind(level.as_str())
        .bind(category)
        .bind(actor)
        .bind(&message)
        .execute(pool)
        .await;
    match res {
        Ok(r) => {
            let id = r.last_insert_rowid();
            if id % 100 == 0 {
                let _ = sqlx::query("DELETE FROM activity_log WHERE id <= ?").bind(id - KEEP).execute(pool).await;
            }
        }
        Err(e) => tracing::warn!("could not write activity log entry: {e}"),
    }
}

pub async fn info(pool: &SqlitePool, category: &str, actor: Option<&str>, message: impl Into<String>) {
    log(pool, Level::Info, category, actor, message).await
}

pub async fn warn(pool: &SqlitePool, category: &str, actor: Option<&str>, message: impl Into<String>) {
    log(pool, Level::Warn, category, actor, message).await
}

pub async fn error(pool: &SqlitePool, category: &str, actor: Option<&str>, message: impl Into<String>) {
    log(pool, Level::Error, category, actor, message).await
}

#[derive(Debug, Default, serde::Deserialize)]
pub struct Filter {
    /// `info` (everything), `warn` (warnings and errors) or `error`.
    pub level: Option<String>,
    pub category: Option<String>,
    pub q: Option<String>,
    /// Only entries older than this id (paging).
    pub before: Option<i64>,
    pub limit: Option<i64>,
}

pub async fn list(pool: &SqlitePool, f: &Filter) -> sqlx::Result<Vec<Entry>> {
    let levels: &[&str] = match f.level.as_deref() {
        Some("error") => &["error"],
        Some("warn") => &["warn", "error"],
        _ => &["info", "warn", "error"],
    };
    let like = f.q.as_deref().map(str::trim).filter(|q| !q.is_empty()).map(|q| format!("%{q}%"));
    sqlx::query_as(
        "SELECT * FROM activity_log
         WHERE category <> 'connection' AND level IN (?1, ?2, ?3)
           AND (?4 IS NULL OR category = ?4)
           AND (?5 IS NULL OR message LIKE ?5 OR actor LIKE ?5)
           AND (?6 IS NULL OR id < ?6)
         ORDER BY id DESC LIMIT ?7",
    )
    .bind(levels[0])
    .bind(*levels.get(1).unwrap_or(&levels[0]))
    .bind(*levels.get(2).unwrap_or(&levels[0]))
    .bind(f.category.as_deref().filter(|c| !c.is_empty()))
    .bind(like)
    .bind(f.before)
    .bind(f.limit.unwrap_or(100).clamp(1, 500))
    .fetch_all(pool)
    .await
}

pub async fn connection_errors(pool: &SqlitePool) -> sqlx::Result<Vec<Entry>> {
    sqlx::query_as("SELECT * FROM activity_log WHERE category = 'connection' ORDER BY id DESC LIMIT 100")
        .fetch_all(pool).await
}

/// Errors of the last 24 hours, without calendar connection problems.
pub async fn recent_errors(pool: &SqlitePool) -> sqlx::Result<i64> {
    sqlx::query_scalar("SELECT COUNT(*) FROM activity_log WHERE category <> 'connection' AND level = 'error' AND created_at >= ?")
        .bind((chrono::Utc::now() - chrono::Duration::hours(24)).to_rfc3339_opts(chrono::SecondsFormat::Secs, true))
        .fetch_one(pool)
        .await
}

pub async fn categories(pool: &SqlitePool) -> sqlx::Result<Vec<String>> {
    sqlx::query_scalar("SELECT DISTINCT category FROM activity_log WHERE category <> 'connection' ORDER BY category").fetch_all(pool).await
}

/// Message of a failed request, attached to the response by `AppError::into_response`.
#[derive(Clone)]
pub struct FailedRequest(pub String);

/// Hides signing link tokens and QR session handles (long alphanumeric segments) in a request
/// path. Record IDs are UUIDs (with dashes) and stay readable.
fn redact_path(path: &str) -> String {
    if path.starts_with("/api/events/calendar/") {
        return "/api/events/calendar/.".into();
    }
    path.split('/')
        .map(|seg| {
            let token = seg.strip_prefix("qr-").unwrap_or(seg);
            if token.len() >= 12 && token.chars().all(|c| c.is_ascii_alphanumeric()) { "…" } else { seg }
        })
        .collect::<Vec<_>>()
        .join("/")
}

/// Records failed requests for signing activity or integration status.
pub async fn record_errors(State(state): State<AppState>, req: Request, next: Next) -> Response {
    let path = req.uri().path();
    let category = if path.starts_with("/api/events/") || path == "/api/admin/events" || path.starts_with("/api/admin/events/") {
        "connection"
    } else {
        "server"
    };
    let what = format!("{} {}", req.method(), redact_path(path));
    let res = next.run(req).await;
    if res.status().is_server_error() {
        let detail = res.extensions().get::<FailedRequest>().map(|f| f.0.clone()).unwrap_or_else(|| res.status().to_string());
        error(&state.pool, category, None, format!("{what} failed: {detail}")).await;
    }
    res
}

#[cfg(test)]
mod tests {
    #[test]
    fn link_tokens_and_session_handles_are_hidden_but_record_ids_are_not() {
        let redact = super::redact_path;
        assert_eq!(redact("/api/public/s/abcdefghijklmnopqrstuvwxyz/form"), "/api/public/s/…/form");
        assert_eq!(redact("/api/public/s/qr-abcdefghijklmnopqrstuvwxyz012345/submit"), "/api/public/s/…/submit");
        assert_eq!(redact("/api/admin/submissions/0b7a4c1e-7a3f-4a52-9d6c-2f7b1f0e9a11"), "/api/admin/submissions/0b7a4c1e-7a3f-4a52-9d6c-2f7b1f0e9a11");
    }
}

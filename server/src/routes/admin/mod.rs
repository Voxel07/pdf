//! Admin API used by the web UI (OIDC session cookie; see `Staff` / `AdminUser` in auth.rs).

mod access;
mod documents;
mod groups;
mod people;
mod storage;
mod templates;

use axum::extract::{DefaultBodyLimit, Query, State};
use axum::http::header;
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::activity;
use crate::auth::{AdminUser, Staff};
use crate::docuseal;
use crate::service::reset_application_data;
use crate::state::AppState;
use crate::util::*;

pub fn router() -> Router<AppState> {
    Router::new()
        .merge(access::router())
        .merge(documents::router())
        .merge(groups::router())
        .merge(people::router())
        .merge(storage::router())
        .merge(templates::router())
        .route("/me", get(me))
        .route("/stats", get(stats))
        .route("/data", delete(reset_data))
        .route("/docuseal/templates", post(docuseal_templates))
        .route("/docuseal/import", get(docuseal_import_status).post(docuseal_import))
        .route("/activity", get(activity_list))
        .route("/status", get(connection_status))
        .layer(DefaultBodyLimit::max(64 * 1024 * 1024))
}

async fn me(Staff(u): Staff, State(st): State<AppState>) -> Json<Value> {
    Json(json!({
        "user": u, "public_url": st.cfg.public_url,
        "export_dir": st.cfg.export_dir,
        "version": crate::version(),
    }))
}

async fn stats(_u: Staff, State(st): State<AppState>) -> AppResult<Json<Value>> {
    let (templates, persons, pending, completed): (i64, i64, i64, i64) = sqlx::query_as(
        "SELECT (SELECT COUNT(*) FROM templates WHERE archived = 0), (SELECT COUNT(*) FROM persons),
                (SELECT COUNT(*) FROM submissions WHERE status = 'pending'), (SELECT COUNT(*) FROM submissions WHERE status = 'completed')",
    )
    .fetch_one(&st.pool)
    .await?;
    Ok(Json(json!({ "templates": templates, "persons": persons, "pending": pending, "completed": completed })))
}

#[derive(Deserialize)]
struct ResetRequest {
    confirmation: String,
}

async fn reset_data(AdminUser(u): AdminUser, State(st): State<AppState>, Json(req): Json<ResetRequest>) -> AppResult<Json<Value>> {
    if req.confirmation != "DELETE ALL DATA" {
        return Err(AppError::bad_request("type DELETE ALL DATA to confirm the reset"));
    }
    reset_application_data(&st).await?;
    tracing::warn!("all signing data deleted by {}", u.username);
    Ok(Json(json!({ "deleted": true })))
}

async fn docuseal_templates(_u: AdminUser, Json(cfg): Json<docuseal::Connection>) -> AppResult<Json<Value>> {
    let client = docuseal::Client::new(cfg)?;
    Ok(Json(json!(client.list_templates().await?)))
}

/// Starts the import in the background; the UI then polls `GET /docuseal/import`.
async fn docuseal_import(AdminUser(u): AdminUser, State(st): State<AppState>, Json(req): Json<docuseal::ImportRequest>) -> AppResult<Json<Value>> {
    docuseal::start(&st, req, &u.username)?;
    Ok(Json(json!(docuseal::progress(&st))))
}

async fn docuseal_import_status(_u: AdminUser, State(st): State<AppState>) -> Json<Value> {
    Json(json!(docuseal::progress(&st)))
}

async fn activity_list(_u: Staff, State(st): State<AppState>, Query(f): Query<activity::Filter>) -> AppResult<Json<Value>> {
    Ok(Json(json!({
        "entries": activity::list(&st.pool, &f).await?,
        "errors_24h": activity::recent_errors(&st.pool).await?,
        "categories": activity::categories(&st.pool).await?,
    })))
}

async fn connection_status(_u: Staff, State(st): State<AppState>) -> AppResult<Response> {
    let (status, detail) = crate::events::connection_status(&st).await;
    let body = Json(json!({
        "calendar": { "status": status, "detail": detail, "checked_at": now() },
        "entries": activity::connection_errors(&st.pool).await?,
    }));
    Ok(([(header::CACHE_CONTROL, "no-store")], body).into_response())
}

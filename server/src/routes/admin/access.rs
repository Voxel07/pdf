//! Users of the admin UI and API tokens.

use axum::extract::{Path, State};
use axum::routing::{delete, get};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::activity;
use crate::auth::{self, AdminUser, ApiAccess, ApiKey, User};
use crate::state::AppState;
use crate::util::*;

pub(super) fn router() -> Router<AppState> {
    Router::new()
        .route("/users", get(users))
        .route("/users/{id}/sessions", delete(revoke_sessions))
        .route("/api-keys", get(api_keys).post(new_api_key))
        .route("/api-keys/{id}", delete(delete_api_key))
}

async fn users(_u: AdminUser, State(st): State<AppState>) -> AppResult<Json<Vec<User>>> {
    Ok(Json(auth::list_users(&st).await?))
}

async fn revoke_sessions(AdminUser(actor): AdminUser, State(st): State<AppState>, Path(id): Path<String>) -> AppResult<Json<Value>> {
    let count = auth::revoke_user_sessions(&st, &id).await?;
    activity::info(&st.pool, "auth", Some(&actor.username), format!("revoked {count} session(s) for user {id}")).await;
    Ok(Json(json!({ "revoked": count })))
}

async fn api_keys(_u: AdminUser, State(st): State<AppState>) -> AppResult<Json<Vec<ApiKey>>> {
    Ok(Json(auth::list_api_keys(&st).await?))
}

#[derive(Deserialize)]
struct KeyReq {
    name: String,
    access: ApiAccess,
    expires_days: Option<i64>,
}

async fn new_api_key(AdminUser(u): AdminUser, State(st): State<AppState>, Json(req): Json<KeyReq>) -> AppResult<Json<Value>> {
    let (id, key) = auth::create_api_key(&st, req.name.trim(), req.access, req.expires_days, Some(&u.id)).await?;
    activity::info(&st.pool, "api", Some(u.username.as_str()), format!("API token '{}' created", req.name.trim())).await;
    Ok(Json(json!({ "id": id, "key": key })))
}

async fn delete_api_key(AdminUser(u): AdminUser, State(st): State<AppState>, Path(id): Path<String>) -> AppResult<Json<Value>> {
    let name = auth::delete_api_key(&st, &id).await?;
    activity::info(&st.pool, "api", Some(&u.username), format!("API token '{name}' revoked")).await;
    Ok(Json(json!({ "ok": true })))
}

//! People and their Discord accounts.

use axum::extract::{Path, Query, State};
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::activity;
use crate::auth::{AdminUser, Staff};
use crate::models::*;
use crate::service::*;
use crate::state::AppState;
use crate::util::*;

pub(super) fn router() -> Router<AppState> {
    Router::new()
        .route("/persons", get(list).post(create))
        .route("/persons/merge", post(merge))
        .route("/persons/link-discord", post(link_discord))
        .route("/persons/{id}", put(update).delete(remove))
        .route("/persons/{id}/discord", post(add_discord))
        .route("/discord/{discord_id}", delete(remove_discord))
}

async fn log(st: &AppState, actor: &str, message: String) {
    activity::info(&st.pool, "person", Some(actor), message).await;
}

async fn list(_u: Staff, State(st): State<AppState>, Query(q): Query<PersonQuery>) -> AppResult<Json<Vec<PersonListItem>>> {
    Ok(Json(list_people(&st.pool, &q).await?))
}

async fn create(Staff(u): Staff, State(st): State<AppState>, Json(req): Json<PersonInput>) -> AppResult<Json<Person>> {
    let p = create_person_with_account(&st.pool, &req).await?;
    log(&st, &u.username, format!("person {} created", p.name)).await;
    Ok(Json(p))
}

async fn update(Staff(u): Staff, State(st): State<AppState>, Path(id): Path<String>, Json(req): Json<PersonInput>) -> AppResult<Json<Person>> {
    let (old, p) = update_person(&st.pool, &id, &req).await?;
    // which details changed, but not the ZIP code or e-mail address itself
    let mut changes = Vec::new();
    if p.name != old.name { changes.push(format!("renamed from {}", old.name)); }
    if p.zip != old.zip { changes.push("zip code changed".into()); }
    if p.email != old.email { changes.push("e-mail changed".into()); }
    if p.notes != old.notes { changes.push("notes changed".into()); }
    if !changes.is_empty() {
        log(&st, &u.username, format!("person {}: {}", p.name, changes.join(", "))).await;
    }
    Ok(Json(p))
}

async fn remove(AdminUser(u): AdminUser, State(st): State<AppState>, Path(id): Path<String>) -> AppResult<Json<Value>> {
    let name = delete_person(&st.pool, &id).await?;
    log(&st, &u.username, format!("person {name} and their documents deleted")).await;
    Ok(Json(json!({ "ok": true })))
}

#[derive(Deserialize)]
struct DiscordReq {
    discord_id: String,
    username: Option<String>,
}

async fn add_discord(Staff(u): Staff, State(st): State<AppState>, Path(id): Path<String>, Json(req): Json<DiscordReq>) -> AppResult<Json<Value>> {
    let discord_id = req.discord_id.trim();
    let p = add_discord_account(&st.pool, &id, discord_id, req.username.as_deref()).await?;
    log(&st, &u.username, format!("Discord account {discord_id} linked to {}", p.name)).await;
    Ok(Json(json!({ "discord_accounts": discord_accounts(&st.pool, &id).await? })))
}

async fn remove_discord(Staff(u): Staff, State(st): State<AppState>, Path(discord_id): Path<String>) -> AppResult<Json<Value>> {
    let p = remove_discord_account(&st.pool, &discord_id).await?;
    log(&st, &u.username, format!("Discord account {discord_id} unlinked from {}", p.name)).await;
    Ok(Json(json!({ "ok": true })))
}

#[derive(Deserialize)]
struct MergeReq {
    from: String,
    into: String,
}

async fn merge(Staff(u): Staff, State(st): State<AppState>, Json(req): Json<MergeReq>) -> AppResult<Json<Person>> {
    let from = get_person(&st.pool, &req.from).await?;
    let p = merge_persons(&st.pool, &req.from, &req.into).await?;
    log(&st, &u.username, format!("person {} merged into {}", from.name, p.name)).await;
    Ok(Json(p))
}

#[derive(Deserialize)]
struct LinkReq {
    old_discord_id: String,
    new_discord_id: String,
}

async fn link_discord(Staff(u): Staff, State(st): State<AppState>, Json(req): Json<LinkReq>) -> AppResult<Json<Person>> {
    let p = link_discord_accounts(&st.pool, req.old_discord_id.trim(), req.new_discord_id.trim(), None).await?;
    let msg = format!("Discord account {} linked to {} (replaces {})", req.new_discord_id.trim(), p.name, req.old_discord_id.trim());
    log(&st, &u.username, msg).await;
    Ok(Json(p))
}

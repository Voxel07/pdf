//! Submissions ("documents" in the UI).

use axum::extract::{Path, Query, State};
use axum::response::Response;
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::Engine;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::activity;
use crate::auth::{AdminUser, Staff};
use crate::routes::public::pdf_response;
use crate::service::*;
use crate::state::AppState;
use crate::util::*;

pub(super) fn router() -> Router<AppState> {
    Router::new()
        .route("/submissions", get(list).post(create))
        .route("/submissions/{id}", get(detail).delete(remove))
        .route("/submissions/{id}/pdf", get(pdf))
        .route("/submissions/{id}/revoke", post(revoke))
        .route("/submissions/{id}/reset-lock", post(reset_lock))
        .route("/submissions/{id}/rotate-token", post(rotate_token))
}

async fn log(st: &AppState, actor: &str, message: String) {
    activity::info(&st.pool, "document", Some(actor), message).await;
}

async fn list(_u: Staff, State(st): State<AppState>, Query(q): Query<SubmissionQuery>) -> AppResult<Json<Vec<Value>>> {
    Ok(Json(list_submissions(&st, &q).await?))
}

#[derive(Deserialize)]
struct CreateSubReq {
    template_id: String,
    person_id: String,
    #[serde(default)]
    force_new: bool,
}

async fn create(Staff(u): Staff, State(st): State<AppState>, Json(req): Json<CreateSubReq>) -> AppResult<Json<Value>> {
    let t = get_template(&st.pool, &req.template_id).await?;
    let p = get_person(&st.pool, &req.person_id).await?;
    let (s, created) = find_or_create_submission(&st.pool, &t, &p, req.force_new, None).await?;
    if created {
        log(&st, &u.username, format!("signing link for '{}' created for {}", t.name, p.name)).await;
    }
    let mut v = submission_json(&st, &s, &t).await?;
    v["created"] = json!(created);
    Ok(Json(v))
}

async fn detail(_u: Staff, State(st): State<AppState>, Path(id): Path<String>) -> AppResult<Json<Value>> {
    let s = get_submission(&st.pool, &id).await?;
    let t = get_template(&st.pool, &s.template_id).await?;
    let mut v = submission_json(&st, &s, &t).await?;
    let values = load_values(&st.pool, &s.id).await?;
    let rounds = load_rounds(&st.pool, &s.id).await?;
    v["can_add_handout_entries"] = json!(s.failed_attempts < st.cfg.max_name_attempts
        && can_add_handout_entries(&t, &s, &done_sections(&t, &values, &rounds)));
    let b64 = base64::engine::general_purpose::STANDARD;
    v["values"] = json!(values
        .iter()
        .map(|fv| {
            let f = t.fields.iter().find(|f| f.id == fv.field_id);
            json!({
                "field_id": fv.field_id,
                "field_name": f.map(|f| f.name.clone()),
                "type": f.map(|f| f.kind),
                "section": f.map(|f| f.section),
                "value": fv.value,
                "display": f.and_then(|f| value_text(f, &fv.value)),
                "image": fv.image.as_ref().map(|i| format!("data:image/png;base64,{}", b64.encode(i))),
                "round_id": fv.round_id,
            })
        })
        .collect::<Vec<_>>());
    v["rounds"] = json!(rounds);
    v["sections"] = json!(t.sections);
    v["discord_accounts"] = json!(discord_accounts(&st.pool, &s.person_id).await?);
    Ok(Json(v))
}

async fn pdf(_u: Staff, State(st): State<AppState>, Path(id): Path<String>) -> AppResult<Response> {
    let s = get_submission(&st.pool, &id).await?;
    let (name, bytes) = render_submission(&st, &s).await?;
    Ok(pdf_response(bytes, &name, false))
}

async fn revoke(Staff(u): Staff, State(st): State<AppState>, Path(id): Path<String>) -> AppResult<Json<Value>> {
    revoke_submission(&st.pool, &id).await?;
    log(&st, &u.username, format!("{} revoked", describe_submission(&st.pool, &id).await)).await;
    Ok(Json(json!({ "ok": true })))
}

async fn reset_lock(Staff(u): Staff, State(st): State<AppState>, Path(id): Path<String>) -> AppResult<Json<Value>> {
    unlock_submission(&st.pool, &id).await?;
    log(&st, &u.username, format!("signing link unlocked for {}", describe_submission(&st.pool, &id).await)).await;
    Ok(Json(json!({ "ok": true })))
}

async fn rotate_token(Staff(u): Staff, State(st): State<AppState>, Path(id): Path<String>) -> AppResult<Json<Value>> {
    let s = rotate_submission_token(&st.pool, &id).await?;
    log(&st, &u.username, format!("new signing link for {}", describe_submission(&st.pool, &id).await)).await;
    let t = get_template(&st.pool, &s.template_id).await?;
    Ok(Json(submission_json(&st, &s, &t).await?))
}

async fn remove(AdminUser(u): AdminUser, State(st): State<AppState>, Path(id): Path<String>) -> AppResult<Json<Value>> {
    let what = describe_submission(&st.pool, &id).await;
    delete_submission(&st.pool, &id).await?;
    log(&st, &u.username, format!("{what} deleted")).await;
    Ok(Json(json!({ "ok": true })))
}

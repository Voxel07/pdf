//! Templates and their general links.

use axum::extract::{Multipart, Path, Query, State};
use axum::http::header;
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::activity;
use crate::auth::{AdminUser, Staff};
use crate::models::*;
use crate::routes::public::pdf_response;
use crate::service::{self, *};
use crate::state::AppState;
use crate::util::*;

pub(super) fn router() -> Router<AppState> {
    Router::new()
        .route("/templates", get(list).post(upload))
        .route("/templates/{id}", get(template).put(update).delete(archive))
        .route("/templates/{id}/permanent", delete(delete_permanently))
        .route("/templates/{id}/duplicate", post(duplicate))
        .route("/templates/{id}/pdf", get(pdf).put(replace_pdf))
        .route("/templates/{id}/preview.pdf", get(preview_pdf))
        .route("/templates/{id}/links", get(links).post(new_link))
        .route("/links/{id}", put(change_link).delete(remove_link))
        .route("/links/{id}/qr.svg", get(link_qr))
}

async fn log(st: &AppState, actor: &str, message: String) {
    activity::info(&st.pool, "template", Some(actor), message).await;
}

#[derive(Deserialize)]
struct ListQuery {
    #[serde(default)]
    archived: bool,
}

async fn list(_u: Staff, State(st): State<AppState>, Query(q): Query<ListQuery>) -> AppResult<Json<Vec<TemplateListItem>>> {
    Ok(Json(list_templates_with_counts(&st.pool, q.archived).await?))
}

/// The `file` of an upload form and its name: the `name` field, or else the file name.
async fn read_upload(mut mp: Multipart) -> AppResult<(Option<String>, Vec<u8>)> {
    let mut name = None;
    let mut pdf_bytes = None;
    while let Some(field) = mp.next_field().await.map_err(|e| AppError::bad_request(e.to_string()))? {
        match field.name() {
            Some("name") => name = Some(field.text().await.map_err(|e| AppError::bad_request(e.to_string()))?),
            Some("file") => {
                let fname = field.file_name().map(String::from);
                let data = field.bytes().await.map_err(|e| AppError::bad_request(e.to_string()))?;
                if name.as_deref().is_none_or(str::is_empty) {
                    name = fname.map(|f| f.trim_end_matches(".pdf").trim_end_matches(".PDF").to_string());
                }
                pdf_bytes = Some(data.to_vec());
            }
            _ => {}
        }
    }
    Ok((name, pdf_bytes.ok_or_else(|| AppError::bad_request("missing file"))?))
}

async fn upload(Staff(u): Staff, State(st): State<AppState>, mp: Multipart) -> AppResult<Json<Template>> {
    let (name, pdf_bytes) = read_upload(mp).await?;
    let name = name.filter(|n| !n.trim().is_empty()).unwrap_or_else(|| "Untitled".into());
    let t = create_template(&st, name.trim(), &pdf_bytes, vec![], vec![], None).await?;
    log(&st, &u.username, format!("template '{}' uploaded ({} pages)", t.name, t.page_count)).await;
    Ok(Json(t))
}

#[derive(Deserialize, Default)]
struct DuplicateReq {
    name: Option<String>,
}

/// New template based on an existing one (PDF, fields, sections and settings are copied).
async fn duplicate(Staff(u): Staff, State(st): State<AppState>, Path(id): Path<String>, body: Option<Json<DuplicateReq>>) -> AppResult<Json<Template>> {
    let req = body.map(|b| b.0).unwrap_or_default();
    let src = get_template(&st.pool, &id).await?;
    let t = duplicate_template(&st, &src.id, req.name.as_deref()).await?;
    log(&st, &u.username, format!("template '{}' created from '{}'", t.name, src.name)).await;
    Ok(Json(t))
}

async fn template(_u: Staff, State(st): State<AppState>, Path(id): Path<String>) -> AppResult<Json<Template>> {
    Ok(Json(get_template(&st.pool, &id).await?))
}

async fn update(
    Staff(u): Staff,
    State(st): State<AppState>,
    Path(id): Path<String>,
    Json(up): Json<TemplateUpdate>,
) -> AppResult<Json<Template>> {
    let t = update_template(&st, &id, up).await?;
    log(&st, &u.username, format!("template '{}' saved", t.name)).await;
    Ok(Json(t))
}

async fn archive(Staff(u): Staff, State(st): State<AppState>, Path(id): Path<String>) -> AppResult<Json<Value>> {
    let (t, documents) = archive_template(&st, &id).await?;
    if documents == 0 {
        log(&st, &u.username, format!("template '{}' deleted", t.name)).await;
        Ok(Json(json!({ "deleted": true })))
    } else {
        log(&st, &u.username, format!("template '{}' archived ({documents} documents kept)", t.name)).await;
        Ok(Json(json!({ "archived": true })))
    }
}

async fn delete_permanently(AdminUser(u): AdminUser, State(st): State<AppState>, Path(id): Path<String>) -> AppResult<Json<Value>> {
    let name = delete_template(&st, &id).await?;
    log(&st, &u.username, format!("template '{name}' and its documents deleted")).await;
    Ok(Json(json!({ "deleted": true })))
}

async fn pdf(_u: Staff, State(st): State<AppState>, Path(id): Path<String>) -> AppResult<Response> {
    let t = get_template(&st.pool, &id).await?;
    Ok(pdf_response(service::template_pdf(&st, &t.id).await?, &format!("{}.pdf", t.slug), true))
}

async fn replace_pdf(Staff(u): Staff, State(st): State<AppState>, Path(id): Path<String>, mp: Multipart) -> AppResult<Json<Template>> {
    let (_, pdf_bytes) = read_upload(mp).await?;
    let t = replace_template_pdf(&st, &id, pdf_bytes).await?;
    log(&st, &u.username, format!("PDF of template '{}' replaced ({} pages)", t.name, t.page_count)).await;
    Ok(Json(t))
}

async fn preview_pdf(_u: Staff, State(st): State<AppState>, Path(id): Path<String>) -> AppResult<Response> {
    let t = get_template(&st.pool, &id).await?;
    Ok(pdf_response(render_sample(&st, &t).await?, &format!("{}-preview.pdf", t.slug), true))
}

// ---------------------------------------------------------------------------------------
// General links + QR codes

fn link_json(st: &AppState, l: &PublicLink) -> Value {
    let mut v = serde_json::to_value(l).unwrap();
    v["url"] = json!(st.public_link_url(&l.token));
    v
}

async fn links(_u: Staff, State(st): State<AppState>, Path(id): Path<String>) -> AppResult<Json<Value>> {
    let list = list_links(&st.pool, &id).await?;
    Ok(Json(json!(list.iter().map(|l| link_json(&st, l)).collect::<Vec<_>>())))
}

async fn new_link(Staff(u): Staff, State(st): State<AppState>, Path(id): Path<String>, Json(req): Json<LinkInput>) -> AppResult<Json<Value>> {
    let l = create_link(&st.pool, &id, &req, &u.username).await?;
    log(&st, &u.username, format!("{} created", describe_link(&st.pool, &l).await?)).await;
    Ok(Json(link_json(&st, &l)))
}

async fn change_link(Staff(u): Staff, State(st): State<AppState>, Path(id): Path<String>, Json(req): Json<LinkInput>) -> AppResult<Json<Value>> {
    let l = update_link(&st.pool, &id, &req).await?;
    let change = match req.active { Some(true) => "enabled", Some(false) => "disabled", None => "changed" };
    log(&st, &u.username, format!("{} {change}", describe_link(&st.pool, &l).await?)).await;
    Ok(Json(link_json(&st, &l)))
}

async fn remove_link(Staff(u): Staff, State(st): State<AppState>, Path(id): Path<String>) -> AppResult<Json<Value>> {
    let l = delete_link(&st.pool, &id).await?;
    log(&st, &u.username, format!("{} deleted", describe_link(&st.pool, &l).await?)).await;
    Ok(Json(json!({ "ok": true })))
}

async fn link_qr(_u: Staff, State(st): State<AppState>, Path(id): Path<String>) -> AppResult<Response> {
    let l = get_link(&st.pool, &id).await?;
    let code = qrcode::QrCode::with_error_correction_level(st.public_link_url(&l.token), qrcode::EcLevel::M)
        .map_err(|e| anyhow::anyhow!("QR code: {e:?}"))?;
    let svg = code.render::<qrcode::render::svg::Color>().min_dimensions(480, 480).quiet_zone(true).build();
    Ok(([(header::CONTENT_TYPE, "image/svg+xml"), (header::CACHE_CONTROL, "private, max-age=300")], svg).into_response())
}

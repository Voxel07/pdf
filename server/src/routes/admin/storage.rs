//! Exports and backups.

use axum::extract::{Path, State};
use axum::http::{header, StatusCode};
use axum::response::Response;
use axum::routing::{get, post, put};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::activity;
use crate::auth::{AdminUser, Staff};
use crate::backup;
use crate::export_job;
use crate::service::check_output_dir;
use crate::state::AppState;
use crate::util::*;

pub(super) fn router() -> Router<AppState> {
    Router::new()
        .route("/export/jobs", post(export_job_start))
        .route("/export/jobs/{id}", get(export_job_status))
        .route("/export/jobs/{id}/download", get(export_job_download))
        .route("/backup", get(backup_overview))
        .route("/backup/config", put(backup_config))
        .route("/backup/run", post(backup_run))
        .route("/backup/files/{name}", get(backup_download).delete(backup_delete))
}

#[derive(Deserialize)]
struct ExportJobReq {
    kind: export_job::Kind,
    dir: Option<String>,
    template_id: Option<String>,
}

/// Starts a disk export (admin) or a ZIP build (staff) in the background; the UI polls the
/// job for its progress bar and downloads a ZIP from `/export/jobs/{id}/download`.
async fn export_job_start(Staff(u): Staff, State(st): State<AppState>, Json(req): Json<ExportJobReq>) -> AppResult<Json<Value>> {
    if req.kind == export_job::Kind::Disk && !u.is_admin() {
        return Err(AppError::new(StatusCode::FORBIDDEN, "forbidden", "only admins can export to the server disk"));
    }
    let dir = req.dir.filter(|d| !d.trim().is_empty()).map(std::path::PathBuf::from);
    if let Some(dir) = &dir {
        check_output_dir(&st, dir)?;
    }
    let job = export_job::start(&st, export_job::StartRequest { kind: req.kind, dir, template: req.template_id }, &u.username).await?;
    Ok(Json(json!(job)))
}

async fn export_job_status(_u: Staff, State(st): State<AppState>, Path(id): Path<String>) -> AppResult<Json<Value>> {
    Ok(Json(json!(export_job::get(&st, &id)?)))
}

async fn export_job_download(_u: Staff, State(st): State<AppState>, Path(id): Path<String>) -> AppResult<Response> {
    let job = export_job::get(&st, &id)?;
    let failed = job.report.map(|r| r.failed.len()).unwrap_or(0);
    let (name, zip) = export_job::take_zip(&st, &id)?;
    let path = zip.0.clone();
    // the archive file is deleted once the download stream (holding `zip`) is dropped
    let failed = vec![(header::HeaderName::from_static("x-export-failed"), failed.to_string())];
    download_response(&path, "application/zip", &name, zip, failed).await
}

async fn backup_overview(_u: AdminUser, State(st): State<AppState>) -> AppResult<Json<Value>> {
    let cfg = backup::load_config(&st).await?;
    let status = backup::load_status(&st).await?;
    let dir = std::path::PathBuf::from(&cfg.dir);
    let files = st.blocking(move || backup::list_backups(&dir)).await?;
    Ok(Json(json!({
        "config": cfg, "status": status, "files": files,
        "default_dir": st.cfg.backup_dir, "timezone": chrono::Local::now().format("server time, UTC%:z").to_string(),
        "running": st.backup_running.try_lock().is_err(), "includes_calendar": st.cfg.events_enabled,
    })))
}

async fn backup_config(AdminUser(u): AdminUser, State(st): State<AppState>, Json(cfg): Json<backup::BackupConfig>) -> AppResult<Json<Value>> {
    let (cfg, status) = backup::save_config(&st, cfg).await?;
    activity::info(&st.pool, "backup", Some(&u.username), "backup schedule changed").await;
    Ok(Json(json!({ "config": cfg, "status": status })))
}

async fn backup_run(AdminUser(u): AdminUser, State(st): State<AppState>) -> AppResult<Json<Value>> {
    let status = backup::run_backup(&st, &format!("manual ({})", u.username)).await?;
    Ok(Json(json!(status)))
}

async fn backup_download(_u: AdminUser, State(st): State<AppState>, Path(name): Path<String>) -> AppResult<Response> {
    let cfg = backup::load_config(&st).await?;
    let path = backup::backup_path(&cfg.dir, &name)?;
    if !tokio::fs::symlink_metadata(&path).await.is_ok_and(|meta| meta.file_type().is_file()) {
        return Err(AppError::not_found("backup not found"));
    }
    download_response(&path, "application/zip", &name, (), vec![]).await
}

async fn backup_delete(AdminUser(u): AdminUser, State(st): State<AppState>, Path(name): Path<String>) -> AppResult<Json<Value>> {
    let cfg = backup::load_config(&st).await?;
    tokio::fs::remove_file(backup::backup_path(&cfg.dir, &name)?).await.map_err(|_| AppError::not_found("backup not found"))?;
    activity::info(&st.pool, "backup", Some(&u.username), format!("backup {name} deleted")).await;
    Ok(Json(json!({ "ok": true })))
}

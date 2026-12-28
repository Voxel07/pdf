//! Core business logic shared by the admin API, the bot API, the public signing pages,
//! the DocuSeal importer and the CLI. Route handlers check access, call these modules and
//! write the activity log.

mod documents;
mod export;
mod links;
mod people;
mod render;
mod signing;
mod templates;

pub use documents::*;
pub use export::*;
pub use links::*;
pub use people::*;
pub use render::*;
pub use signing::*;
pub use templates::*;

use std::path::{Path, PathBuf};

use sqlx::SqlitePool;

use crate::state::AppState;
use crate::util::*;

/// Starts a transaction that takes SQLite's write lock up front, so everything read inside it
/// stays current until commit. Concurrent writers wait (busy timeout) instead of interleaving.
pub async fn begin_write(pool: &SqlitePool) -> AppResult<sqlx::Transaction<'static, sqlx::Sqlite>> {
    Ok(pool.begin_with("BEGIN IMMEDIATE").await?)
}

/// The caller holds the write gate exclusively (see `backup::write_gate`). Detached jobs can outlive their start request.
pub async fn reset_application_data(state: &AppState) -> AppResult<()> {
    let _backup = state.backup_running.try_lock().map_err(|_| AppError::conflict("backup_running", "wait for the backup to finish and try again"))?;
    if state.import.lock().unwrap().running || state.export_jobs.lock().unwrap().values().any(|j| j.running) {
        return Err(AppError::conflict("job_running", "wait for the import or export to finish and try again"));
    }

    let mut tx = begin_write(&state.pool).await?;
    // Also collect PDFs left behind by an interrupted upload or an older deletion.
    let mut files = tokio::fs::read_dir(state.cfg.data_dir.join("templates")).await?;
    while let Some(file) = files.next_entry().await? {
        let path = file.path();
        if path.extension().is_some_and(|ext| ext == "pdf")
            && let Some(id) = path.file_stem().and_then(|s| s.to_str())
            && uuid::Uuid::parse_str(id).is_ok()
            && !file.file_type().await?.is_dir()
        {
            sqlx::query("INSERT OR IGNORE INTO deleted_template_pdfs (id) VALUES (?)").bind(id).execute(&mut *tx).await?;
        }
    }
    // Foreign keys remove documents, values, signing rounds, links, accounts and sessions.
    sqlx::raw_sql("DELETE FROM templates; DELETE FROM persons; DELETE FROM person_groups; DELETE FROM users; DELETE FROM api_keys;
                   DELETE FROM oidc_states; DELETE FROM settings; DELETE FROM activity_log; DELETE FROM sqlite_sequence;")
        .execute(&mut *tx).await?;
    tx.commit().await?;
    state.clear_rate_limits();
    *state.import.lock().unwrap() = Default::default();
    state.export_jobs.lock().unwrap().clear();
    state.clean_deleted_pdfs().await?;
    Ok(())
}

/// `path` with its longest existing prefix resolved (symlinks, `..`); the missing rest is
/// appended as given.
fn resolve_partly(path: &Path) -> PathBuf {
    let mut existing = path.to_path_buf();
    let mut rest = Vec::new();
    while !existing.exists() {
        match existing.file_name() {
            Some(name) => {
                rest.push(name.to_owned());
                existing.pop();
            }
            None => break,
        }
    }
    let mut out = existing.canonicalize().unwrap_or(existing);
    for name in rest.iter().rev() {
        out.push(name);
    }
    out
}

/// Export and backup folders chosen in the admin UI must be absolute and must not be the
/// published web folder (anything written there is downloadable without login) or hold the
/// live data (the database folder itself or its template PDFs).
pub fn check_output_dir(state: &AppState, dir: &Path) -> AppResult<()> {
    if !dir.is_absolute() || dir.components().any(|c| c == std::path::Component::ParentDir) {
        return Err(AppError::bad_request("the folder must be an absolute path without '..'"));
    }
    let target = resolve_partly(dir);
    let web = resolve_partly(&state.cfg.web_dir);
    let data = resolve_partly(&state.cfg.data_dir);
    if target.starts_with(&web) {
        return Err(AppError::bad_request("the folder must not be inside the published web folder"));
    }
    if target == data || target.starts_with(data.join("templates")) {
        return Err(AppError::bad_request("the folder must not be the data folder or its templates folder"));
    }
    Ok(())
}

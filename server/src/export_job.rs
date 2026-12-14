//! Exports that run in the background so the admin UI can show a progress bar: a disk
//! export, or a ZIP that is built on the server and downloaded once it is ready.
//!
//! Jobs live in memory only; a ZIP is a temporary file. A finished job's ZIP is deleted
//! after its download or after [`KEEP`], whichever comes first.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde::Serialize;

use crate::activity;
use crate::service::{self, ExportReport};
use crate::state::AppState;
use crate::util::*;

/// How long a finished job (and an undownloaded ZIP) is kept.
const KEEP: Duration = Duration::from_secs(30 * 60);
/// Exports render every document, so only a few may run at once.
const MAX_RUNNING: usize = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Disk,
    Zip,
}

#[derive(Clone, Serialize)]
pub struct ExportJob {
    pub id: String,
    pub kind: Kind,
    pub running: bool,
    /// Documents rendered so far, and how many the export has.
    pub done: usize,
    pub total: usize,
    /// `rendering`, `packing` (ZIP), `finished` or `failed`.
    pub phase: String,
    pub template_name: Option<String>,
    pub started_by: String,
    pub started_at: String,
    pub finished_at: Option<String>,
    pub report: Option<ExportReport>,
    pub error: Option<String>,
    /// A ZIP is ready to be downloaded.
    pub ready: bool,
    pub filename: Option<String>,
    #[serde(skip)]
    zip: Option<Arc<TempFile>>,
    #[serde(skip)]
    finished: Option<Instant>,
}

pub struct StartRequest {
    pub kind: Kind,
    pub dir: Option<PathBuf>,
    pub template: Option<String>,
}

fn prune(state: &AppState) {
    state.export_jobs.lock().unwrap().retain(|_, j| j.finished.is_none_or(|f| f.elapsed() < KEEP));
}

/// Capture files from the previous process before accepting requests. Periodic cleanup
/// only examines this list, so even a long-running new export cannot be mistaken for stale
/// work. Legacy names are included to clean leftovers when upgrading.
fn startup_files(dir: &std::path::Path, prefix: &str) -> std::io::Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        let legacy = name.strip_prefix("pdfsign-export-")
            .map(|s| s.strip_suffix(".zip").unwrap_or(s))
            .is_some_and(|s| s.len() == 10 && s.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_'));
        if name.starts_with(prefix) || legacy { files.push(entry.path()); }
    }
    Ok(files)
}

fn cleanup_stale_files(files: &mut Vec<PathBuf>) {
    files.retain(|path| {
        let cleanup = || -> std::io::Result<bool> {
            let metadata = match std::fs::symlink_metadata(path) {
                Ok(metadata) => metadata,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
                Err(e) => return Err(e),
            };
            if !metadata.modified()?.elapsed().is_ok_and(|age| age >= KEEP) { return Ok(true); }
            if metadata.is_dir() {
                std::fs::remove_dir_all(path)?;
            } else {
                std::fs::remove_file(path)?;
            }
            Ok(false)
        };
        match cleanup() {
            Ok(keep) => keep,
            Err(e) => {
                tracing::warn!("stale export cleanup failed for {}: {e}", path.display());
                true
            }
        }
    });
}

pub(crate) fn staging_purpose(state: &AppState) -> String {
    let key = sha256_hex(state.cfg.data_dir.to_string_lossy().as_bytes());
    format!("pdfsign-export-{}", &key[..16])
}

pub async fn spawn_cleanup(state: AppState) {
    let prefix = format!(".{}-", staging_purpose(&state));
    let files = match state.blocking(move || startup_files(&std::env::temp_dir(), &prefix)).await {
        Ok(Ok(files)) => files,
        result => {
            tracing::warn!("could not list stale exports: {result:?}");
            Vec::new()
        }
    };
    tokio::spawn(async move {
        let mut files = files;
        let mut interval = tokio::time::interval(Duration::from_secs(60));
        loop {
            interval.tick().await;
            prune(&state);
            // Newly crashed files younger than KEEP also expire without another restart.
            if !files.is_empty() {
                files = state.blocking(move || { cleanup_stale_files(&mut files); files }).await.unwrap_or_default();
            }
        }
    });
}

/// Starts an export and returns its job; poll [`get`] for progress.
pub async fn start(state: &AppState, req: StartRequest, actor: &str) -> AppResult<ExportJob> {
    prune(state);
    let template = match req.template.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
        Some(t) => Some(service::get_template(&state.pool, t).await?),
        None => None,
    };
    let id = random_token(16);
    let job = ExportJob {
        id: id.clone(),
        kind: req.kind,
        running: true,
        done: 0,
        total: 0,
        phase: "rendering".into(),
        template_name: template.as_ref().map(|t| t.name.clone()),
        started_by: actor.to_string(),
        started_at: now(),
        finished_at: None,
        report: None,
        error: None,
        ready: false,
        filename: None,
        zip: None,
        finished: None,
    };
    {
        // Resolve the template before taking the lock, then check and reserve together.
        // No await may separate these two operations.
        let mut jobs = state.export_jobs.lock().unwrap();
        if jobs.values().filter(|j| j.running).count() >= MAX_RUNNING {
            return Err(AppError::conflict("export_busy", "two exports are already running - wait for one to finish"));
        }
        jobs.insert(id.clone(), job.clone());
    }

    let dir = req.dir.unwrap_or_else(|| state.cfg.export_dir.clone());
    let state = state.clone();
    let actor = actor.to_string();
    let kind = req.kind;
    tokio::spawn(async move {
        let work = tokio::spawn({
            let state = state.clone();
            let id = id.clone();
            let template = template.clone();
            let dir = dir.clone();
            async move {
                let jobs = state.export_jobs.clone();
                let progress = move |done: usize, total: usize| {
                    if let Some(j) = jobs.lock().unwrap().get_mut(&id) {
                        j.done = done;
                        j.total = total;
                        if kind == Kind::Zip && total > 0 && done == total {
                            j.phase = "packing".into();
                        }
                    }
                };
                let only = template.as_ref().map(|t| t.id.as_str());
                match kind {
                    Kind::Disk => service::export_all_with(&state, &dir, only, &progress).await.map(|r| (r, None)),
                    Kind::Zip => service::export_zip_with(&state, only, &progress).await.map(|(zip, r)| (r, Some(zip))),
                }
            }
        });
        let result = match work.await {
            Ok(r) => r.map_err(|e| e.message),
            Err(e) => Err(format!("the export stopped unexpectedly: {e}")),
        };
        let scope = template.as_ref().map(|t| format!("'{}'", t.name)).unwrap_or_else(|| "all templates".into());
        let what = match kind {
            Kind::Disk => format!("export of {scope} to {}", dir.display()),
            Kind::Zip => format!("ZIP download of {scope}"),
        };
        match &result {
            Ok((r, _)) if r.failed.is_empty() => {
                activity::info(&state.pool, "export", Some(actor.as_str()), format!("{what}: {} PDF(s) written", r.written)).await
            }
            Ok((r, _)) => {
                let msg = format!("{what}: {} PDF(s) written, {} failed: {}", r.written, r.failed.len(), r.failed.join("; "));
                activity::error(&state.pool, "export", Some(actor.as_str()), msg).await
            }
            Err(e) => activity::error(&state.pool, "export", Some(actor.as_str()), format!("{what} failed: {e}")).await,
        }
        let filename = match &template {
            Some(t) => format!("signatures-{}-{}.zip", safe_filename(&t.slug), chrono::Utc::now().format("%Y-%m-%d")),
            None => format!("signatures-{}.zip", chrono::Utc::now().format("%Y-%m-%d")),
        };
        if let Some(j) = state.export_jobs.lock().unwrap().get_mut(&id) {
            j.running = false;
            j.finished_at = Some(now());
            j.finished = Some(Instant::now());
            match result {
                Ok((report, zip)) => {
                    j.phase = "finished".into();
                    j.done = j.total;
                    j.ready = zip.is_some();
                    j.filename = zip.as_ref().map(|_| filename);
                    j.zip = zip.map(Arc::new);
                    j.report = Some(report);
                }
                Err(e) => {
                    j.phase = "failed".into();
                    j.error = Some(e);
                }
            }
        }
    });
    Ok(job)
}

pub fn get(state: &AppState, id: &str) -> AppResult<ExportJob> {
    prune(state);
    state.export_jobs.lock().unwrap().get(id).cloned().ok_or_else(|| AppError::not_found("export not found (it may have expired)"))
}

/// Hands out a finished ZIP once; the job keeps its report but no longer holds the archive.
pub fn take_zip(state: &AppState, id: &str) -> AppResult<(String, Arc<TempFile>)> {
    let mut jobs = state.export_jobs.lock().unwrap();
    let j = jobs.get_mut(id).ok_or_else(|| AppError::not_found("export not found (it may have expired)"))?;
    let zip = j.zip.take().ok_or_else(|| AppError::not_found("this ZIP is not ready or was already downloaded"))?;
    j.ready = false;
    Ok((j.filename.clone().unwrap_or_else(|| "signatures.zip".into()), zip))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn startup_cleanup_removes_only_stale_exports() {
        let staging = crate::backup::PrivateDir::create(&std::env::temp_dir(), "pdfsign-cleanup-test").unwrap();
        let dir = &staging.0;
        let old = dir.join(".pdfsign-export-test-old.zip");
        let fresh = dir.join(".pdfsign-export-test-fresh.zip");
        let unrelated = dir.join("other.zip");
        let old_dir = dir.join(".pdfsign-export-test-old-dir");
        for path in [&old, &fresh, &unrelated] { std::fs::write(path, b"private").unwrap(); }
        std::fs::create_dir(&old_dir).unwrap();
        std::fs::write(old_dir.join("private.pdf"), b"private").unwrap();
        let expired = std::time::SystemTime::now() - KEEP - Duration::from_secs(1);
        for path in [&old, &old_dir, &unrelated] {
            std::fs::File::open(path).unwrap().set_times(std::fs::FileTimes::new().set_modified(expired)).unwrap();
        }
        let mut files = startup_files(dir, ".pdfsign-export-test-").unwrap();
        cleanup_stale_files(&mut files);
        assert!(!old.exists());
        assert!(!old_dir.exists());
        assert!(fresh.exists());
        assert!(unrelated.exists());
        // A new export created after startup is excluded even if it becomes old.
        let newer = dir.join(".pdfsign-export-test-new.zip");
        std::fs::write(&newer, b"active").unwrap();
        for path in [&fresh, &newer] {
            std::fs::File::open(path).unwrap().set_times(std::fs::FileTimes::new().set_modified(expired)).unwrap();
        }
        cleanup_stale_files(&mut files);
        assert!(!fresh.exists());
        assert!(newer.exists());
    }

    #[tokio::test]
    async fn capacity_is_reserved_atomically_and_periodic_pruning_needs_no_api_calls() {
        let e = crate::tests::env().await;
        let template = service::create_template(&e.st, "Export", &crate::pdf::tests::blank_pdf(), vec![], vec![], None).await.unwrap();
        let person = service::create_person(&e.st.pool, "Export Signer", None, None).await.unwrap();
        let (sub, _) = service::find_or_create_submission(&e.st.pool, &template, &person, false, None).await.unwrap();
        sqlx::query("UPDATE submissions SET status = 'completed', completed_at = ? WHERE id = ?")
            .bind(now()).bind(sub.id).execute(&e.st.pool).await.unwrap();
        let cpu = e.st.pause_cpu().await;
        // Hold every connection so background jobs cannot finish before all starts race.
        let mut connections = Vec::new();
        for _ in 0..8 { connections.push(e.st.pool.acquire().await.unwrap()); }
        let mut starts = Vec::new();
        for _ in 0..16 {
            let state = e.st.clone();
            let template_id = template.id.clone();
            starts.push(tokio::spawn(async move {
                start(&state, StartRequest { kind: Kind::Zip, dir: None, template: Some(template_id) }, "test").await
            }));
        }
        tokio::task::yield_now().await;
        drop(connections);
        let mut accepted = 0;
        for request in starts {
            match request.await.unwrap() {
                Ok(_) => accepted += 1,
                Err(e) => assert_eq!(e.code, "export_busy"),
            }
        }
        assert_eq!(accepted, MAX_RUNNING);
        drop(cpu);
        tokio::time::timeout(Duration::from_secs(10), async {
            while e.st.export_jobs.lock().unwrap().values().any(|j| j.running) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }).await.unwrap();
        let paths: Vec<_> = {
            let mut jobs = e.st.export_jobs.lock().unwrap();
            jobs.values_mut().map(|j| {
                j.finished = Some(Instant::now() - KEEP - Duration::from_secs(1));
                j.zip.as_ref().unwrap().0.clone()
            }).collect()
        };
        spawn_cleanup(e.st.clone()).await;
        tokio::time::timeout(Duration::from_secs(10), async {
            while !e.st.export_jobs.lock().unwrap().is_empty() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }).await.unwrap();
        assert!(paths.iter().all(|p| !p.exists()));
    }
}

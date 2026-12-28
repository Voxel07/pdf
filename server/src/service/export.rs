//! Exports of all signed documents, to a folder or a ZIP archive.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use anyhow::Context;
use serde::Serialize;

use super::*;
use crate::models::*;
use crate::state::AppState;
use crate::util::*;

#[derive(Debug, Clone, Serialize, Default)]
pub struct ExportReport {
    pub dir: String,
    pub written: usize,
    pub failed: Vec<String>,
}

/// Writes every completed submission (of one template, if given) as PDF to
/// `<dir>/<template-slug>/<file>.pdf` plus an `index.csv`. Files have deterministic names, so
/// re-exporting updates continued forms.
pub async fn export_all(state: &AppState, dir: &Path, template: Option<&str>) -> AppResult<ExportReport> {
    export_all_with(state, dir, template, &|_, _| {}).await
}

/// Called with `(documents done, documents total)` while an export runs.
pub type ExportProgress<'a> = &'a (dyn Fn(usize, usize) + Send + Sync);

/// [`export_all`] reporting its progress after every document.
pub async fn export_all_with(state: &AppState, dir: &Path, template: Option<&str>, progress: ExportProgress<'_>) -> AppResult<ExportReport> {
    let only = match template.filter(|t| !t.trim().is_empty()) {
        Some(t) => Some(get_template(&state.pool, t.trim()).await?.id),
        None => None,
    };
    let subs: Vec<Submission> =
        sqlx::query_as("SELECT * FROM submissions WHERE status = 'completed' AND (?1 IS NULL OR template_id = ?1) ORDER BY completed_at")
            .bind(&only)
            .fetch_all(&state.pool)
            .await?;
    tokio::fs::create_dir_all(dir).await?;
    let total = subs.len();
    progress(0, total);
    let mut report = ExportReport { dir: dir.display().to_string(), ..Default::default() };
    let mut csv = String::from("file,template,person,discord_ids,status,completed_at,valid_until,submission_id\n");
    let mut templates: HashMap<String, Template> = HashMap::new();
    for (i, s) in subs.into_iter().enumerate() {
        if i > 0 {
            progress(i, total);
        }
        if !templates.contains_key(&s.template_id) {
            templates.insert(s.template_id.clone(), get_template(&state.pool, &s.template_id).await?);
        }
        let t = &templates[&s.template_id];
        match render_submission_for(state, &s, t).await {
            Ok(Rendered { filename: name, bytes, person, accounts }) => {
                let sub_dir: PathBuf = dir.join(filename_component(&t.slug)?);
                tokio::fs::create_dir_all(&sub_dir).await?;
                tokio::fs::write(sub_dir.join(filename_component(&name)?), bytes).await?;
                report.written += 1;
                let ids: Vec<String> = accounts.into_iter().map(|a| a.discord_id).collect();
                let v = validity(t, &s);
                csv.push_str(&format!(
                    "{},{},{},{},{},{},{},{}\n",
                    csv_escape(&format!("{}/{}", t.slug, name)),
                    csv_escape(&t.name),
                    csv_escape(&person.name),
                    ids.join(" "),
                    if v.expired { "expired" } else { "completed" },
                    s.completed_at.clone().unwrap_or_default(),
                    v.valid_until.unwrap_or_default(),
                    s.id
                ));
            }
            Err(e) => report.failed.push(format!("{}: {}", s.id, e.message)),
        }
    }
    tokio::fs::write(dir.join("index.csv"), csv).await?;
    progress(total, total);
    Ok(report)
}

/// Quotes a CSV cell. Cells that a spreadsheet would run as a formula (`=`, `+`, `-`, `@`,
/// tab or carriage return first) get a leading apostrophe, since names are self-registered.
fn csv_escape(s: &str) -> String {
    let s = if s.starts_with(['=', '+', '-', '@', '\t', '\r']) { format!("'{s}") } else { s.to_string() };
    if s.contains([',', '"', '\n', '\r']) { format!("\"{}\"", s.replace('"', "\"\"")) } else { s }
}

/// Same as [`export_all`] but as a zip archive in a temporary file (deleted when the
/// returned handle is dropped), reporting its progress; after the last document the
/// archive is packed. Documents that could not be rendered are listed in `FAILED.txt`
/// inside the archive and in the returned report.
pub async fn export_zip_with(state: &AppState, template: Option<&str>, progress: ExportProgress<'_>) -> AppResult<(TempFile, ExportReport)> {
    let staging = crate::backup::PrivateDir::create(&std::env::temp_dir(), &crate::export_job::staging_purpose(state))?;
    let tmp = staging.0.clone();
    let report = export_all_with(state, &tmp, template, progress).await?;
    if !report.failed.is_empty() {
        let text = format!("{} document(s) could not be rendered and are missing from this archive:\n{}\n", report.failed.len(), report.failed.join("\n"));
        tokio::fs::write(tmp.join("FAILED.txt"), text).await?;
    }
    let (src, dst) = (tmp.clone(), tmp.with_extension("zip"));
    let packed = tokio::task::spawn_blocking(move || -> anyhow::Result<TempFile> {
        let _staging = staging;
        let file = crate::backup::private_file(&dst)?;
        let archive = TempFile(dst);
        let mut zw = zip::ZipWriter::new(std::io::BufWriter::new(file));
        let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated).large_file(true);
        for entry in walk(&src)? {
            let rel = entry.strip_prefix(&src)?.to_string_lossy().replace('\\', "/");
            zw.start_file(rel, opts)?;
            std::io::copy(&mut std::fs::File::open(&entry)?, &mut zw)?;
        }
        std::io::Write::flush(&mut zw.finish()?)?;
        Ok(archive)
    })
    .await
    .context("zip task");
    Ok((packed??, report))
}

fn walk(dir: &Path) -> anyhow::Result<Vec<PathBuf>> {
    let mut out = Vec::new();
    for e in std::fs::read_dir(dir)? {
        let p = e?.path();
        if p.is_dir() { out.extend(walk(&p)?) } else { out.push(p) }
    }
    out.sort();
    Ok(out)
}

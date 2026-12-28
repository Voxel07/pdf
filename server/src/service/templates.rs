//! Templates: the source PDF with its fields and sections.

use std::collections::BTreeSet;

use serde::Serialize;
use sqlx::{SqliteConnection, SqliteExecutor, SqlitePool};

use super::begin_write;
use crate::models::*;
use crate::pdf;
use crate::state::AppState;
use crate::util::*;

pub async fn get_template<'e>(ex: impl SqliteExecutor<'e>, id_or_slug: &str) -> AppResult<Template> {
    let row: Option<TemplateRow> = sqlx::query_as("SELECT * FROM templates WHERE id = ? OR slug = ?")
        .bind(id_or_slug)
        .bind(id_or_slug)
        .fetch_optional(ex)
        .await?;
    row.map(Template::from).ok_or_else(|| AppError::not_found(format!("template '{id_or_slug}' not found")))
}

pub async fn list_templates(pool: &SqlitePool, include_archived: bool) -> AppResult<Vec<Template>> {
    let rows: Vec<TemplateRow> =
        sqlx::query_as("SELECT * FROM templates WHERE archived = 0 OR ? ORDER BY name COLLATE NOCASE")
            .bind(include_archived)
            .fetch_all(pool)
            .await?;
    Ok(rows.into_iter().map(Template::from).collect())
}

#[derive(Serialize)]
pub struct TemplateListItem {
    #[serde(flatten)]
    pub template: Template,
    pub submission_count: i64,
}

pub async fn list_templates_with_counts(pool: &SqlitePool, include_archived: bool) -> AppResult<Vec<TemplateListItem>> {
    let counts: std::collections::HashMap<String, i64> =
        sqlx::query_as::<_, (String, i64)>("SELECT template_id, COUNT(*) FROM submissions GROUP BY template_id")
            .fetch_all(pool)
            .await?
            .into_iter()
            .collect();
    Ok(list_templates(pool, include_archived)
        .await?
        .into_iter()
        .map(|template| TemplateListItem { submission_count: counts.get(&template.id).copied().unwrap_or(0), template })
        .collect())
}

async fn unique_slug(conn: &mut SqliteConnection, base: &str, exclude_id: Option<&str>) -> AppResult<String> {
    let base = slugify(base);
    let mut slug = base.clone();
    let mut i = 2;
    loop {
        let taken: Option<(String,)> = sqlx::query_as("SELECT id FROM templates WHERE slug = ?")
            .bind(&slug)
            .fetch_optional(&mut *conn)
            .await?;
        match taken {
            Some((id,)) if Some(id.as_str()) != exclude_id => {
                slug = format!("{base}-{i}");
                i += 1;
            }
            _ => return Ok(slug),
        }
    }
}

pub async fn create_template(
    state: &AppState,
    name: &str,
    pdf_bytes: &[u8],
    fields: Vec<Field>,
    sections: Vec<Section>,
    source: Option<String>,
) -> AppResult<Template> {
    let bytes = pdf_bytes.to_vec();
    let pages = state.blocking(move || pdf::page_count(&bytes)).await?.map_err(|e| AppError::bad_request(format!("{e:#}")))?;
    if pages == 0 {
        return Err(AppError::bad_request("PDF has no pages"));
    }
    let id = new_id();
    let mut tx = begin_write(&state.pool).await?;
    let slug = unique_slug(&mut tx, name, None).await?;
    let sections = if sections.is_empty() {
        vec![Section { id: 0, name: "Main".into(), required: true }]
    } else {
        sections
    };
    let ts = now();
    validate_template(&Template {
        id: id.clone(), slug: slug.clone(), name: name.into(), description: String::new(),
        category: TemplateCategory::Standard, validity_days: None, page_count: pages as i64,
        pdf_sha256: sha256_hex(pdf_bytes), fields: fields.clone(), sections: sections.clone(),
        source: source.clone(), archived: false, created_at: ts.clone(), updated_at: ts.clone(),
    })?;
    sqlx::query(
        "INSERT INTO templates (id, slug, name, description, validity_days, page_count, pdf_sha256, fields, sections, source, created_at, updated_at)
         VALUES (?, ?, ?, '', NULL, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&id)
    .bind(&slug)
    .bind(name)
    .bind(pages as i64)
    .bind(sha256_hex(pdf_bytes))
    .bind(serde_json::to_string(&fields).unwrap())
    .bind(serde_json::to_string(&sections).unwrap())
    .bind(source)
    .bind(&ts)
    .bind(&ts)
    .execute(&mut *tx)
    .await?;
    // the PDF is in place before the template becomes visible, and gone if that fails
    let path = state.template_pdf_path(&id);
    let saved: AppResult<()> = async {
        tokio::fs::write(&path, pdf_bytes).await?;
        tx.commit().await?;
        Ok(())
    }.await;
    if let Err(e) = saved {
        let _ = tokio::fs::remove_file(&path).await;
        return Err(e);
    }
    get_template(&state.pool, &id).await
}

#[derive(Debug, serde::Deserialize)]
pub struct TemplateUpdate {
    pub name: Option<String>,
    pub slug: Option<String>,
    pub description: Option<String>,
    pub category: Option<TemplateCategory>,
    /// `Some(None)` clears validity (forever valid).
    #[serde(default, with = "double_option")]
    pub validity_days: Option<Option<i64>>,
    pub fields: Option<Vec<Field>>,
    pub sections: Option<Vec<Section>>,
    pub archived: Option<bool>,
}

mod double_option {
    use serde::{Deserialize, Deserializer};
    pub fn deserialize<'de, D, T>(d: D) -> Result<Option<Option<T>>, D::Error>
    where
        D: Deserializer<'de>,
        T: Deserialize<'de>,
    {
        Ok(Some(Option::deserialize(d)?))
    }
}

pub async fn update_template(state: &AppState, id: &str, up: TemplateUpdate) -> AppResult<Template> {
    let mut tx = begin_write(&state.pool).await?;
    let original = get_template(&mut *tx, id).await?;
    let mut t = original.clone();
    if let Some(name) = up.name {
        if name.trim().is_empty() {
            return Err(AppError::bad_request("name must not be empty"));
        }
        t.name = name.trim().to_string();
    }
    if let Some(slug) = up.slug {
        t.slug = unique_slug(&mut tx, &slug, Some(&t.id)).await?;
    }
    if let Some(d) = up.description {
        t.description = d;
    }
    if let Some(v) = up.validity_days {
        validate_validity_days(v)?;
        t.validity_days = v;
    }
    if let Some(sections) = up.sections {
        t.sections = sections;
    }
    if let Some(fields) = up.fields {
        t.fields = fields;
    }
    if let Some(a) = up.archived {
        t.archived = a;
    }
    // the saved template is checked as a whole: changing only the sections must not leave
    // fields pointing at a removed section
    if has_signed_documents(&mut *tx, &t.id).await? {
        // New fields belong in new sections: changing membership of an existing section
        // changes what its stored signing round says was signed.
        let changed = original.fields.iter().any(|f| !t.fields.contains(f))
            || original.sections.iter().any(|sec| {
                !t.sections.contains(sec) || original.fields.iter().filter(|f| f.section == sec.id).map(|f| &f.id).collect::<BTreeSet<_>>()
                    != t.fields.iter().filter(|f| f.section == sec.id).map(|f| &f.id).collect::<BTreeSet<_>>()
            });
        if changed {
            return Err(AppError::conflict("template_signed", "This template has signed documents. Duplicate the template to change existing fields or sections."));
        }
    }
    validate_template(&t)?;
    sqlx::query(
        "UPDATE templates SET name=?, slug=?, description=?, category=COALESCE(?, category), validity_days=?, fields=?, sections=?, archived=?, updated_at=? WHERE id=?",
    )
    .bind(&t.name)
    .bind(&t.slug)
    .bind(&t.description)
    .bind(up.category.map(TemplateCategory::as_str))
    .bind(t.validity_days)
    .bind(serde_json::to_string(&t.fields).unwrap())
    .bind(serde_json::to_string(&t.sections).unwrap())
    .bind(t.archived)
    .bind(now())
    .bind(&t.id)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    get_template(&state.pool, &t.id).await
}

async fn has_signed_documents<'e>(ex: impl SqliteExecutor<'e>, template_id: &str) -> AppResult<bool> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM submissions s WHERE s.template_id = ? AND
         (s.status = 'completed' OR EXISTS(SELECT 1 FROM rounds r WHERE r.submission_id = s.id)
          OR EXISTS(SELECT 1 FROM field_values v WHERE v.submission_id = s.id)))"
    ).bind(template_id).fetch_one(ex).await?)
}

/// Replaces the source PDF and keeps the fields where they are. Signed documents are rebuilt
/// from this PDF, so a template that has any keeps the one that was signed.
pub async fn replace_template_pdf(state: &AppState, id: &str, pdf_bytes: Vec<u8>) -> AppResult<Template> {
    let sha256 = sha256_hex(&pdf_bytes);
    let (pages, pdf_bytes) = state.blocking(move || (pdf::page_count(&pdf_bytes), pdf_bytes)).await?;
    let pages = pages.map_err(|e| AppError::bad_request(format!("{e:#}")))?;
    if pages == 0 {
        return Err(AppError::bad_request("PDF has no pages"));
    }
    // A backup copies the PDFs after its database snapshot. One that starts later waits for
    // this request at the write gate.
    if state.backup_running.try_lock().is_err() {
        return Err(AppError::conflict("backup_running", "a backup is running - please try again in a moment"));
    }
    let mut tx = begin_write(&state.pool).await?;
    let mut t = get_template(&mut *tx, id).await?;
    if state.import.lock().unwrap().running {
        return Err(AppError::conflict("import_running", "a DocuSeal import is running - please try again when it is done"));
    }
    if has_signed_documents(&mut *tx, &t.id).await? {
        return Err(AppError::conflict("template_signed", "This template has signed documents, which keep their PDF. Copy the template to use a new PDF."));
    }
    if let Some(f) = t.fields.iter().find(|f| f.page as usize >= pages) {
        return Err(AppError::bad_request(format!(
            "the new PDF has {pages} page(s), but the field '{}' is on page {}. Delete the fields on missing pages and save first",
            f.name, f.page + 1
        )));
    }
    t.page_count = pages as i64;
    validate_template(&t)?;
    // Without its source, a later import does not add documents signed on the original PDF.
    sqlx::query("UPDATE templates SET pdf_sha256 = ?, page_count = ?, source = NULL, updated_at = ? WHERE id = ?")
        .bind(&sha256).bind(t.page_count).bind(now()).bind(&t.id).execute(&mut *tx).await?;

    let path = state.template_pdf_path(&t.id);
    let new_path = path.with_extension("pdf.new");
    let previous = template_pdf(state, &t.id).await?;
    let written = async {
        tokio::fs::write(&new_path, &pdf_bytes).await?;
        tokio::fs::rename(&new_path, &path).await
    }.await;
    if let Err(e) = written {
        let _ = tokio::fs::remove_file(&new_path).await;
        return Err(e.into());
    }
    if let Err(e) = tx.commit().await {
        tokio::fs::write(&path, previous).await?;
        return Err(e.into());
    }
    get_template(&state.pool, &t.id).await
}

pub fn validate_validity_days(days: Option<i64>) -> AppResult<()> {
    if days.is_some_and(|d| !(1..=36500).contains(&d)) {
        return Err(AppError::bad_request("validity_days must be between 1 and 36500, or null"));
    }
    Ok(())
}

pub const AUTOFILL_KINDS: [&str; 3] = ["person_name", "today", "discord_id"];

/// Checks sections, fields, autofill settings and geometry of a template as it will be saved.
fn validate_template(t: &Template) -> AppResult<()> {
    validate_validity_days(t.validity_days)?;
    if t.name.trim().is_empty() {
        return Err(AppError::bad_request("name must not be empty"));
    }
    let bad = |m: String| Err(AppError::bad_request(m));
    if t.sections.is_empty() {
        return bad("a template needs at least one section".into());
    }
    let mut section_ids = BTreeSet::new();
    for s in &t.sections {
        if !section_ids.insert(s.id) {
            return bad(format!("duplicate section id {}", s.id));
        }
        if s.name.trim().is_empty() {
            return bad(format!("section {} needs a name", s.id));
        }
    }
    let mut ids = BTreeSet::new();
    let mut names = BTreeSet::new();
    const EPS: f64 = 1e-3;
    for f in &t.fields {
        if f.id.is_empty() || !ids.insert(f.id.clone()) {
            return bad(format!("duplicate or empty field id '{}'", f.id));
        }
        if f.name.trim().is_empty() || !names.insert(f.name.trim().to_lowercase()) {
            return bad(format!("field names must be unique and non-empty ('{}')", f.name));
        }
        if f.page as i64 >= t.page_count {
            return bad(format!("field '{}' is on a non-existent page", f.name));
        }
        if !section_ids.contains(&f.section) {
            return bad(format!("field '{}' references unknown section {}", f.name, f.section));
        }
        let geom = [f.x, f.y, f.w, f.h];
        if geom.iter().any(|v| !v.is_finite())
            || f.w <= 0.0
            || f.h <= 0.0
            || f.x < -EPS
            || f.y < -EPS
            || f.x + f.w > 1.0 + EPS
            || f.y + f.h > 1.0 + EPS
        {
            return bad(format!("field '{}' lies (partly) outside its page", f.name));
        }
        if f.font_size.is_some_and(|s| !s.is_finite() || s <= 0.0 || f64::from(s) > pdf::MAX_FONT_SIZE) {
            return bad(format!("field '{}' needs a font size between 1 and {}", f.name, pdf::MAX_FONT_SIZE));
        }
        if let (Some(min), Some(max)) = (f.min, f.max)
            && min > max {
                return bad(format!("field '{}': minimum is larger than maximum", f.name));
            }
        match f.autofill.as_deref() {
            None => {
                if f.kind == FieldKind::Select && f.options.is_empty() {
                    return bad(format!("select field '{}' needs options", f.name));
                }
            }
            Some(a) if !AUTOFILL_KINDS.contains(&a) => return bad(format!("field '{}': unknown autofill '{a}'", f.name)),
            Some(_) if f.kind == FieldKind::Signature => return bad(format!("signature field '{}' cannot be autofilled", f.name)),
            Some(_) if f.kind == FieldKind::Checkbox => return bad(format!("checkbox '{}' cannot be autofilled", f.name)),
            Some(_) => {}
        }
    }
    // a required section without anything to fill in could never be signed, so no document
    // of this template could be completed (a template without any fields is still a draft)
    if !t.fields.is_empty() {
        for s in t.sections.iter().filter(|s| s.required) {
            if !t.fields.iter().any(|f| f.section == s.id && f.autofill.is_none()) {
                return bad(format!("required section '{}' has no field the signer can fill in", s.name));
            }
        }
    }
    Ok(())
}

/// Creates a new template from an existing one: same PDF, fields, sections, description and
/// validity and category. Documents, general links and import origin are omitted.
pub async fn duplicate_template(state: &AppState, id: &str, name: Option<&str>) -> AppResult<Template> {
    let src = get_template(&state.pool, id).await?;
    validate_validity_days(src.validity_days)?;
    let name = name.map(str::trim).filter(|n| !n.is_empty()).map(String::from).unwrap_or_else(|| format!("{} (copy)", src.name));
    let pdf_bytes = template_pdf(state, &src.id).await?;
    let fields: Vec<Field> = src.fields.iter().cloned().map(|f| Field { source_ref: None, ..f }).collect();
    let t = create_template(state, &name, &pdf_bytes, fields, src.sections.clone(), None).await?;
    sqlx::query("UPDATE templates SET description = ?, validity_days = ?, category = ? WHERE id = ?")
        .bind(&src.description)
        .bind(src.validity_days)
        .bind(src.category.as_str())
        .bind(&t.id)
        .execute(&state.pool)
        .await?;
    get_template(&state.pool, &t.id).await
}

pub async fn template_pdf(state: &AppState, template_id: &str) -> AppResult<Vec<u8>> {
    tokio::fs::read(state.template_pdf_path(template_id))
        .await
        .map_err(|e| AppError::new(axum::http::StatusCode::INTERNAL_SERVER_ERROR, "io", format!("template PDF missing: {e}")))
}

/// Archives a template, or deletes one that has no documents. Returns the template and how
/// many documents were kept.
pub async fn archive_template(state: &AppState, id: &str) -> AppResult<(Template, i64)> {
    let mut tx = begin_write(&state.pool).await?;
    let t = get_template(&mut *tx, id).await?;
    let documents: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM submissions WHERE template_id = ?").bind(&t.id).fetch_one(&mut *tx).await?;
    let change = if documents == 0 { "DELETE FROM templates WHERE id = ?" } else { "UPDATE templates SET archived = 1 WHERE id = ?" };
    sqlx::query(change).bind(&t.id).execute(&mut *tx).await?;
    tx.commit().await?;
    if documents == 0 {
        state.clean_deleted_pdfs().await?;
    }
    Ok((t, documents))
}

/// Deletes a template, its PDF and all its documents. Returns its name.
pub async fn delete_template(state: &AppState, id: &str) -> AppResult<String> {
    let name = sqlx::query_scalar("DELETE FROM templates WHERE id = ? RETURNING name").bind(id).fetch_one(&state.pool).await?;
    state.clean_deleted_pdfs().await?;
    Ok(name)
}

//! Checks and stores what a signer enters.

use std::collections::{BTreeSet, HashMap};
use std::io::Cursor;

use base64::Engine;
use chrono::{NaiveDate, Utc};

use super::*;
use crate::models::*;
use crate::pdf;
use crate::state::AppState;
use crate::util::*;

/// Signature images from signers: PNG data URLs only (what the signature pad produces).
fn decode_image_data_url(s: &str) -> AppResult<Vec<u8>> {
    let b64 = s
        .strip_prefix("data:image/png;base64,")
        .ok_or_else(|| AppError::bad_request("signature must be a base64 PNG data URL"))?;
    let raw = base64::engine::general_purpose::STANDARD
        .decode(b64.trim())
        .map_err(|_| AppError::bad_request("invalid base64 in signature"))?;
    normalize_image_as(&raw, Some(image::ImageFormat::Png)).map_err(|e| AppError::bad_request(format!("invalid signature image: {e}")))
}

/// Re-encodes an image (PNG, JPEG, WebP or GIF) as a compact PNG of at most 1000x1000 px.
pub fn normalize_image(raw: &[u8]) -> anyhow::Result<Vec<u8>> {
    normalize_image_as(raw, None)
}

fn normalize_image_as(raw: &[u8], format: Option<image::ImageFormat>) -> anyhow::Result<Vec<u8>> {
    if raw.len() > 8 * 1024 * 1024 {
        anyhow::bail!("image too large");
    }
    let mut img = pdf::decode_image(raw, format)?;
    if img.width() > 1000 || img.height() > 1000 {
        img = img.resize(1000, 1000, image::imageops::FilterType::Triangle);
    }
    let mut out = Vec::new();
    img.to_rgba8().write_to(&mut Cursor::new(&mut out), image::ImageFormat::Png)?;
    Ok(out)
}

fn validate_value(f: &Field, raw: &str) -> AppResult<String> {
    let v = raw.trim();
    let err = |m: &str| AppError::bad_request(format!("{}: {m}", f.name));
    match f.kind {
        FieldKind::Text => {
            if v.chars().count() > 2000 {
                return Err(err("text is too long"));
            }
            Ok(v.to_string())
        }
        FieldKind::Number => {
            let n: f64 = v.replace(',', ".").parse().map_err(|_| err("not a number"))?;
            if !n.is_finite() {
                return Err(err("not a number"));
            }
            if f.min.is_some_and(|m| n < m) || f.max.is_some_and(|m| n > m) {
                return Err(err("number out of range"));
            }
            Ok(v.replace(',', "."))
        }
        FieldKind::Date => {
            NaiveDate::parse_from_str(v, "%Y-%m-%d").map_err(|_| err("date must be YYYY-MM-DD"))?;
            Ok(v.to_string())
        }
        FieldKind::Select => {
            if !f.options.iter().any(|o| o == v) {
                return Err(err("value is not one of the allowed options"));
            }
            Ok(v.to_string())
        }
        FieldKind::Checkbox if v == CHECKED => Ok(v.to_string()),
        FieldKind::Checkbox => Err(err("a checkbox is either 'true' or left out")),
        FieldKind::Signature => Ok(String::new()),
    }
}

pub struct SubmitContext<'a> {
    pub signer_name: &'a str,
    pub ip: &'a str,
    pub user_agent: &'a str,
    /// SHA-256 of the signer session the request came with. It is checked again inside the
    /// write transaction, so a revocation or token rotation that committed first wins.
    pub session_hash: &'a str,
}

/// Sections of a round that must be complete for the document to count as signed.
fn missing_required<'t>(t: &'t Template, done: &BTreeSet<u32>, touched: &BTreeSet<u32>) -> Vec<&'t Section> {
    t.sections.iter().filter(|s| s.required && !done.contains(&s.id) && !touched.contains(&s.id)).collect()
}

fn check_round(t: &Template, sub: &Submission, done: &BTreeSet<u32>, touched: &BTreeSet<u32>) -> AppResult<()> {
    if sub.status == "revoked" {
        return Err(AppError::new(axum::http::StatusCode::GONE, "revoked", "this document has been revoked"));
    }
    if validity(t, sub).expired {
        return Err(AppError::bad_request("this document has expired; please request a new link"));
    }
    if sub.status == "completed" && t.category != TemplateCategory::Handout {
        return Err(AppError::conflict("document_completed", "this document is complete and cannot accept additions"));
    }
    if let Some(sec) = touched.iter().find(|s| done.contains(s)) {
        let name = t.sections.iter().find(|s| s.id == *sec).map(|s| s.name.as_str()).unwrap_or("this section");
        return Err(AppError::conflict("already_signed", format!("'{name}' was already signed and cannot be changed")));
    }
    let missing = missing_required(t, done, touched);
    if sub.status == "pending" && !missing.is_empty() {
        return Err(AppError::bad_request(format!(
            "please also complete: {}",
            missing.iter().map(|s| s.name.as_str()).collect::<Vec<_>>().join(", ")
        )));
    }
    Ok(())
}

/// A round of values that passed validation but is not stored.
struct PreparedRound {
    touched: BTreeSet<u32>,
    /// Field id, value, and signature image, including autofilled fields.
    values: Vec<(String, String, Option<Vec<u8>>)>,
}

/// Validates a round of values from the signer against the current state of the document
/// and adds the autofilled fields.
async fn prepare_round(
    state: &AppState,
    sub: &Submission,
    t: &Template,
    person: &Person,
    input: &HashMap<String, String>,
) -> AppResult<PreparedRound> {
    let pool = &state.pool;
    let values = load_value_metadata(pool, &sub.id).await?;
    let rounds = load_rounds(pool, &sub.id).await?;
    let done = done_sections(t, &values, &rounds);

    let mut new_values: Vec<(String, String, Option<Vec<u8>>)> = Vec::new();
    let mut touched = BTreeSet::new();
    for (fid, raw) in input {
        if raw.trim().is_empty() {
            continue;
        }
        let f = t.fields.iter().find(|f| &f.id == fid).ok_or_else(|| AppError::bad_request(format!("unknown field {fid}")))?;
        if f.autofill.is_some() {
            continue;
        }
        if done.contains(&f.section) {
            return Err(AppError::conflict("already_signed", format!("'{}' was already signed and cannot be changed", f.name)));
        }
        let value = validate_value(f, raw)?;
        let image = if f.kind == FieldKind::Signature {
            let raw = raw.clone();
            Some(state.blocking(move || decode_image_data_url(&raw)).await??)
        } else {
            None
        };
        touched.insert(f.section);
        new_values.push((f.id.clone(), value, image));
    }
    if touched.is_empty() {
        return Err(AppError::bad_request("nothing to submit"));
    }
    // all required fields of each touched section must be present
    for sec in &touched {
        for f in t.fields.iter().filter(|f| f.section == *sec && f.required && f.autofill.is_none()) {
            if !new_values.iter().any(|(id, _, _)| id == &f.id) {
                return Err(AppError::bad_request(format!("'{}' is required", f.name)));
            }
        }
    }
    // the document is only complete once all required sections are done
    check_round(t, sub, &done, &touched)?;
    // autofill fields of touched sections
    let discord_id: Option<(String,)> = sqlx::query_as("SELECT discord_id FROM discord_accounts WHERE person_id = ? ORDER BY linked_at DESC LIMIT 1")
        .bind(&person.id)
        .fetch_optional(pool)
        .await?;
    for f in t.fields.iter().filter(|f| touched.contains(&f.section)) {
        if let Some(kind) = &f.autofill {
            let v = match kind.as_str() {
                "person_name" => person.name.clone(),
                "today" => Utc::now().format("%Y-%m-%d").to_string(),
                "discord_id" => discord_id.as_ref().map(|d| d.0.clone()).unwrap_or_default(),
                _ => continue,
            };
            new_values.push((f.id.clone(), v, None));
        }
    }
    Ok(PreparedRound { touched, values: new_values })
}

/// The document as it would look once `input` is submitted, without the audit page and
/// without storing anything. The same checks as for submitting apply.
pub async fn preview_round(
    state: &AppState,
    sub: &Submission,
    t: &Template,
    person: &Person,
    input: &HashMap<String, String>,
) -> AppResult<Vec<u8>> {
    let round = prepare_round(state, sub, t, person, input).await?;
    let mut values = load_values(&state.pool, &sub.id).await?;
    values.extend(round.values.into_iter().map(|(field_id, value, image)| FieldValue { field_id, value, image, round_id: 0 }));
    let items = draw_items(t, &values);
    let template_doc = state.template_document(&t.id, &t.pdf_sha256).await?;
    Ok(state.blocking(move || pdf::render(&template_doc, &items, None)).await??)
}

pub fn template_changed() -> AppError {
    AppError::conflict("template_changed", "this template changed; reload the document before submitting")
}

/// Validates and stores a round of values from the signer.
///
/// Input is validated against a snapshot first (so images are decoded outside the write
/// lock), then submission status, session, and section completion are read again inside one
/// `BEGIN IMMEDIATE` transaction that also writes the round, its values and the status.
/// Of two competing rounds for the same section exactly one commits. The result indicates
/// whether the round completed the document for the first time.
pub async fn submit_round(
    state: &AppState,
    sub: &Submission,
    t: &Template,
    person: &Person,
    input: &HashMap<String, String>,
    ctx: SubmitContext<'_>,
) -> AppResult<(Submission, bool)> {
    let pool = &state.pool;
    let PreparedRound { touched, values: new_values } = prepare_round(state, sub, t, person, input).await?;

    let ts = now();
    let mut tx = begin_write(pool).await?;
    // re-read everything the decision depends on; another round, a revocation or a token
    // rotation may have committed since the snapshot above
    let cur: Submission = sqlx::query_as("SELECT * FROM submissions WHERE id = ?")
        .bind(&sub.id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| AppError::not_found("this document no longer exists"))?;
    if cur.token != sub.token {
        return Err(AppError::new(axum::http::StatusCode::UNAUTHORIZED, "session_expired", "this link was replaced - please use the new link"));
    }
    let expires: Option<String> = sqlx::query_scalar("SELECT expires_at FROM signer_sessions WHERE token_hash = ? AND submission_id = ?")
        .bind(ctx.session_hash)
        .bind(&cur.id)
        .fetch_optional(&mut *tx)
        .await?;
    if expires.as_deref().and_then(parse_ts).is_none_or(|e| e <= Utc::now()) {
        return Err(AppError::new(axum::http::StatusCode::UNAUTHORIZED, "session_expired", "session expired - please enter your name again"));
    }
    let values = load_value_metadata(&mut *tx, &cur.id).await?;
    let rounds = load_rounds(&mut *tx, &cur.id).await?;
    let current_template = get_template(&mut *tx, &cur.template_id).await?;
    if current_template.fields != t.fields || current_template.sections != t.sections || current_template.pdf_sha256 != t.pdf_sha256 {
        return Err(template_changed());
    }
    check_round(&current_template, &cur, &done_sections(&current_template, &values, &rounds), &touched)?;

    let round_id = sqlx::query(
        "INSERT INTO rounds (submission_id, sections, signer_name, ip, user_agent, created_at) VALUES (?, ?, ?, ?, ?, ?)",
    )
    .bind(&cur.id)
    .bind(serde_json::to_string(&touched.iter().collect::<Vec<_>>()).unwrap())
    .bind(ctx.signer_name)
    .bind(ctx.ip)
    .bind(ctx.user_agent.chars().take(300).collect::<String>())
    .bind(&ts)
    .execute(&mut *tx)
    .await?
    .last_insert_rowid();
    for (fid, value, image) in new_values {
        // plain INSERT: a signed value is never replaced
        sqlx::query("INSERT INTO field_values (submission_id, field_id, value, image, round_id) VALUES (?, ?, ?, ?, ?)")
            .bind(&cur.id)
            .bind(fid)
            .bind(value)
            .bind(image)
            .bind(round_id)
            .execute(&mut *tx)
            .await?;
    }
    let first_signing = cur.status == "pending";
    if first_signing {
        sqlx::query("UPDATE submissions SET status='completed', completed_at=?, updated_at=? WHERE id=? AND status='pending'")
            .bind(&ts)
            .bind(&ts)
            .bind(&cur.id)
            .execute(&mut *tx)
            .await?;
    } else {
        sqlx::query("UPDATE submissions SET updated_at=? WHERE id=?").bind(&ts).bind(&cur.id).execute(&mut *tx).await?;
    }
    let out = get_submission(&mut *tx, &cur.id).await?;
    tx.commit().await?;
    Ok((out, first_signing))
}

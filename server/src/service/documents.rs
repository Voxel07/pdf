//! Submissions (the app calls them documents): one template issued to one person.

use std::collections::BTreeSet;

use chrono::{Duration, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::{SqliteConnection, SqliteExecutor, SqlitePool};

use super::{begin_write, get_person};
use crate::models::*;
use crate::state::AppState;
use crate::util::*;

pub async fn get_submission<'e>(ex: impl SqliteExecutor<'e>, id: &str) -> AppResult<Submission> {
    Ok(sqlx::query_as("SELECT * FROM submissions WHERE id = ?").bind(id).fetch_one(ex).await?)
}

pub async fn submission_by_token<'e>(ex: impl SqliteExecutor<'e>, token: &str) -> AppResult<Submission> {
    sqlx::query_as("SELECT * FROM submissions WHERE token = ?")
        .bind(token)
        .fetch_optional(ex)
        .await?
        .ok_or_else(|| AppError::not_found("this link is invalid"))
}

#[derive(Debug, Clone, Serialize)]
pub struct Validity {
    pub valid: bool,
    pub valid_until: Option<String>,
    pub expired: bool,
}

pub fn validity(t: &Template, s: &Submission) -> Validity {
    submission_validity(t.validity_days, s)
}

fn submission_validity(validity_days: Option<i64>, s: &Submission) -> Validity {
    if s.status != "completed" {
        return Validity { valid: false, valid_until: None, expired: false };
    }
    let completed = s.completed_at.as_deref().and_then(parse_ts);
    match (validity_days, completed) {
        (Some(days), Some(c)) => {
            let Some(until) = Duration::try_days(days).and_then(|d| c.checked_add_signed(d)) else {
                // A value outside the accepted range must neither panic nor grant perpetual validity.
                return Validity { valid: false, valid_until: None, expired: true };
            };
            let expired = until <= Utc::now();
            Validity { valid: !expired, valid_until: Some(until.to_rfc3339_opts(chrono::SecondsFormat::Secs, true)), expired }
        }
        _ => Validity { valid: true, valid_until: None, expired: false },
    }
}

pub async fn create_submission(
    conn: &mut SqliteConnection,
    template_id: &str,
    person_id: &str,
    source: Option<&str>,
) -> AppResult<Submission> {
    let id = new_id();
    let ts = now();
    sqlx::query(
        "INSERT INTO submissions (id, template_id, person_id, token, status, source, created_at, updated_at) VALUES (?, ?, ?, ?, 'pending', ?, ?, ?)",
    )
    .bind(&id)
    .bind(template_id)
    .bind(person_id)
    .bind(random_token(26))
    .bind(source)
    .bind(&ts)
    .bind(&ts)
    .execute(&mut *conn)
    .await?;
    get_submission(&mut *conn, &id).await
}

/// Returns the submission a person should use for a template: an open (pending) one, or a
/// still-valid completed one, otherwise a newly created one. A continuous document whose
/// sections are all signed counts as full, so its signer continues on a new one.
/// The lookup and the insert share one write transaction, so concurrent bot / QR requests
/// for the same person and template converge on one submission. `force_new` always creates.
pub async fn find_or_create_submission(
    pool: &SqlitePool,
    t: &Template,
    person: &Person,
    force_new: bool,
    source: Option<&str>,
) -> AppResult<(Submission, bool)> {
    let mut tx = begin_write(pool).await?;
    if !force_new {
        let subs: Vec<Submission> = sqlx::query_as(
            "SELECT * FROM submissions WHERE person_id = ? AND template_id = ? AND status != 'revoked' ORDER BY created_at DESC",
        )
        .bind(&person.id)
        .bind(&t.id)
        .fetch_all(&mut *tx)
        .await?;
        if let Some(s) = subs.iter().find(|s| s.status == "pending") {
            return Ok((s.clone(), false));
        }
        for s in subs.iter().filter(|s| validity(t, s).valid) {
            if t.category == TemplateCategory::Handout {
                let done = done_sections(t, &load_value_metadata(&mut *tx, &s.id).await?, &load_rounds(&mut *tx, &s.id).await?);
                // an archived template cannot start a new document, so the full one is shown
                if !t.archived && !can_add_handout_entries(t, s, &done) {
                    continue;
                }
            }
            return Ok((s.clone(), false));
        }
    }
    if t.archived {
        return Err(AppError::bad_request("template is archived"));
    }
    let sub = create_submission(&mut tx, &t.id, &person.id, source).await?;
    tx.commit().await?;
    Ok((sub, true))
}

pub async fn load_values<'e>(ex: impl SqliteExecutor<'e>, submission_id: &str) -> AppResult<Vec<FieldValue>> {
    Ok(sqlx::query_as("SELECT field_id, value, image, round_id FROM field_values WHERE submission_id = ?")
        .bind(submission_id)
        .fetch_all(ex)
        .await?)
}

/// Section checks need field ids, never the signature BLOBs or text values.
pub async fn load_value_metadata<'e>(ex: impl SqliteExecutor<'e>, submission_id: &str) -> AppResult<Vec<FieldValue>> {
    Ok(sqlx::query_as("SELECT field_id, '' AS value, NULL AS image, round_id FROM field_values WHERE submission_id = ?")
        .bind(submission_id).fetch_all(ex).await?)
}

pub async fn load_rounds<'e>(ex: impl SqliteExecutor<'e>, submission_id: &str) -> AppResult<Vec<Round>> {
    Ok(sqlx::query_as("SELECT * FROM rounds WHERE submission_id = ? ORDER BY id")
        .bind(submission_id)
        .fetch_all(ex)
        .await?)
}

/// Sections that were already submitted (and are therefore locked).
pub fn done_sections(t: &Template, values: &[FieldValue], rounds: &[Round]) -> BTreeSet<u32> {
    let mut done = BTreeSet::new();
    for r in rounds {
        if let Ok(ids) = serde_json::from_str::<Vec<u32>>(&r.sections) {
            done.extend(ids);
        }
    }
    for v in values {
        if let Some(f) = t.fields.iter().find(|f| f.id == v.field_id) {
            done.insert(f.section);
        }
    }
    done
}

pub fn can_add_handout_entries(t: &Template, sub: &Submission, done: &BTreeSet<u32>) -> bool {
    t.category == TemplateCategory::Handout && validity(t, sub).valid
        && t.fields.iter().any(|f| f.autofill.is_none() && !done.contains(&f.section))
}

/// Revokes a submission and ends its signer sessions in one write transaction, so no round
/// can commit after the revocation.
pub async fn revoke_submission(pool: &SqlitePool, id: &str) -> AppResult<()> {
    let mut tx = begin_write(pool).await?;
    let n = sqlx::query("UPDATE submissions SET status = 'revoked', updated_at = ? WHERE id = ?").bind(now()).bind(id).execute(&mut *tx).await?;
    if n.rows_affected() == 0 {
        return Err(AppError::not_found("submission not found"));
    }
    sqlx::query("DELETE FROM signer_sessions WHERE submission_id = ?").bind(id).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(())
}

/// Replaces the link token and ends all signer sessions of a submission atomically.
pub async fn rotate_submission_token(pool: &SqlitePool, id: &str) -> AppResult<Submission> {
    let mut tx = begin_write(pool).await?;
    let n = sqlx::query("UPDATE submissions SET token = ?, failed_attempts = 0, updated_at = ? WHERE id = ?")
        .bind(random_token(26))
        .bind(now())
        .bind(id)
        .execute(&mut *tx)
        .await?;
    if n.rows_affected() == 0 {
        return Err(AppError::not_found("submission not found"));
    }
    sqlx::query("DELETE FROM signer_sessions WHERE submission_id = ?").bind(id).execute(&mut *tx).await?;
    let s = get_submission(&mut *tx, id).await?;
    tx.commit().await?;
    Ok(s)
}

/// Lets a signer try their name again after too many wrong ones.
pub async fn unlock_submission(pool: &SqlitePool, id: &str) -> AppResult<()> {
    sqlx::query("UPDATE submissions SET failed_attempts = 0 WHERE id = ? RETURNING id").bind(id).fetch_one(pool).await?;
    Ok(())
}

pub async fn delete_submission(pool: &SqlitePool, id: &str) -> AppResult<()> {
    sqlx::query("DELETE FROM submissions WHERE id = ? RETURNING id").bind(id).fetch_one(pool).await?;
    Ok(())
}

/// "'Template' of Person" for log messages.
pub async fn describe_submission(pool: &SqlitePool, id: &str) -> String {
    let row: Option<(String, String)> = sqlx::query_as(
        "SELECT t.name, p.name FROM submissions s JOIN templates t ON t.id = s.template_id JOIN persons p ON p.id = s.person_id WHERE s.id = ?",
    )
    .bind(id)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten();
    match row {
        Some((t, p)) => format!("'{t}' of {p}"),
        None => format!("document {id}"),
    }
}

pub async fn submission_json(state: &AppState, s: &Submission, t: &Template) -> AppResult<Value> {
    let person = get_person(&state.pool, &s.person_id).await?;
    Ok(submission_summary(state, s, &person.name, &t.name, &t.slug, t.validity_days))
}

pub fn submission_summary(state: &AppState, s: &Submission, person_name: &str, template_name: &str, slug: &str, days: Option<i64>) -> Value {
    let v = submission_validity(days, s);
    json!({
        "id": s.id,
        "template_id": s.template_id,
        "template_slug": slug,
        "template_name": template_name,
        "person_id": s.person_id,
        "person_name": person_name,
        "status": if v.expired { "expired" } else { s.status.as_str() },
        "valid": v.valid,
        "valid_until": v.valid_until,
        "created_at": s.created_at,
        "updated_at": s.updated_at,
        "completed_at": s.completed_at,
        "locked": s.failed_attempts >= state.cfg.max_name_attempts,
        "source": s.source,
        "url": state.sign_url(&s.token),
    })
}

#[derive(Deserialize)]
pub struct SubmissionQuery {
    template_id: Option<String>,
    person_id: Option<String>,
    status: Option<String>,
    q: Option<String>,
    limit: Option<u32>,
    after_key: Option<String>,
    after_id: Option<String>,
}

#[derive(sqlx::FromRow)]
struct DocumentRow {
    #[sqlx(flatten)]
    submission: Submission,
    person_name: String,
    template_name: String,
    slug: String,
    validity_days: Option<i64>,
}

/// One page of documents, most recently changed first.
pub async fn list_submissions(state: &AppState, q: &SubmissionQuery) -> AppResult<Vec<Value>> {
    let like = q.q.as_ref().map(|s| format!("%{}%", s.trim()));
    let rows: Vec<DocumentRow> = sqlx::query_as(
        "SELECT s.*, p.name AS person_name, t.name AS template_name, t.slug, t.validity_days
         FROM document_status s JOIN persons p ON p.id = s.person_id JOIN templates t ON t.id = s.template_id
         WHERE (?1 IS NULL OR s.template_id = ?1) AND (?2 IS NULL OR s.person_id = ?2)
           AND (?3 IS NULL OR s.effective_status = ?3 OR (?3 = 'completed' AND s.status = 'completed'))
           AND (?4 IS NULL OR p.name LIKE ?4 OR EXISTS (SELECT 1 FROM discord_accounts d WHERE d.person_id = p.id AND (d.discord_id LIKE ?4 OR d.username LIKE ?4)))
           AND (?5 IS NULL OR (s.updated_at, s.id) < (?5, ?6))
         ORDER BY s.updated_at DESC, s.id DESC LIMIT ?7",
    )
    .bind(&q.template_id)
    .bind(&q.person_id)
    .bind(q.status.as_deref().filter(|s| !s.is_empty()))
    .bind(like)
    .bind(&q.after_key)
    .bind(&q.after_id)
    .bind(i64::from(q.limit.unwrap_or(500).clamp(1, 500)))
    .fetch_all(&state.pool)
    .await?;
    Ok(rows
        .iter()
        .map(|row| submission_summary(state, &row.submission, &row.person_name, &row.template_name, &row.slug, row.validity_days))
        .collect())
}

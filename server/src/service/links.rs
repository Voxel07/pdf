//! General links to a template, usually printed as QR codes.

use axum::http::StatusCode;
use chrono::Utc;
use serde::Deserialize;
use sqlx::SqlitePool;

use super::get_template;
use crate::models::*;
use crate::util::*;

/// The link behind a scanned code, if it can be used.
pub async fn active_link<'e>(ex: impl sqlx::SqliteExecutor<'e>, token: &str) -> AppResult<PublicLink> {
    let link: PublicLink = sqlx::query_as("SELECT * FROM public_links WHERE token = ?")
        .bind(token)
        .fetch_optional(ex)
        .await?
        .ok_or_else(|| AppError::not_found("this link is invalid"))?;
    let expired = link.expires_at.as_deref().and_then(parse_ts).is_some_and(|e| e <= Utc::now());
    if !link.active || expired {
        return Err(AppError::new(StatusCode::GONE, "inactive", "this link is no longer active"));
    }
    Ok(link)
}

pub async fn get_link(pool: &SqlitePool, id: &str) -> AppResult<PublicLink> {
    Ok(sqlx::query_as("SELECT * FROM public_links WHERE id = ?").bind(id).fetch_one(pool).await?)
}

pub async fn list_links(pool: &SqlitePool, template: &str) -> AppResult<Vec<PublicLink>> {
    let t = get_template(pool, template).await?;
    Ok(sqlx::query_as("SELECT * FROM public_links WHERE template_id = ? ORDER BY created_at DESC").bind(&t.id).fetch_all(pool).await?)
}

#[derive(Deserialize)]
pub struct LinkInput {
    pub label: Option<String>,
    pub active: Option<bool>,
    /// RFC3339 or YYYY-MM-DD (end of that day, UTC); empty string clears it.
    pub expires_at: Option<String>,
}

fn parse_expiry(s: &str) -> AppResult<Option<String>> {
    let s = s.trim();
    if s.is_empty() {
        return Ok(None);
    }
    if let Some(ts) = parse_ts(s) {
        return Ok(Some(ts.to_rfc3339_opts(chrono::SecondsFormat::Secs, true)));
    }
    let d = chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d").map_err(|_| AppError::bad_request("invalid expiry date"))?;
    Ok(Some(format!("{}T23:59:59Z", d.format("%Y-%m-%d"))))
}

pub async fn create_link(pool: &SqlitePool, template: &str, input: &LinkInput, created_by: &str) -> AppResult<PublicLink> {
    let t = get_template(pool, template).await?;
    Ok(sqlx::query_as(
        "INSERT INTO public_links (id, template_id, token, label, active, expires_at, created_by, created_at) VALUES (?, ?, ?, ?, 1, ?, ?, ?) RETURNING *",
    )
    .bind(new_id())
    .bind(&t.id)
    .bind(random_token(12))
    .bind(input.label.as_deref().unwrap_or("").trim())
    .bind(parse_expiry(input.expires_at.as_deref().unwrap_or(""))?)
    .bind(created_by)
    .bind(now())
    .fetch_one(pool)
    .await?)
}

/// Changes the given settings and leaves the others as they are.
pub async fn update_link(pool: &SqlitePool, id: &str, input: &LinkInput) -> AppResult<PublicLink> {
    let expires_at = input.expires_at.as_deref().map(parse_expiry).transpose()?;
    Ok(sqlx::query_as(
        "UPDATE public_links SET label = COALESCE(?, label), active = COALESCE(?, active),
                expires_at = CASE WHEN ? THEN ? ELSE expires_at END WHERE id = ? RETURNING *",
    )
    .bind(input.label.as_deref().map(str::trim))
    .bind(input.active)
    .bind(expires_at.is_some())
    .bind(expires_at.flatten())
    .bind(id)
    .fetch_one(pool)
    .await?)
}

pub async fn delete_link(pool: &SqlitePool, id: &str) -> AppResult<PublicLink> {
    Ok(sqlx::query_as("DELETE FROM public_links WHERE id = ? RETURNING *").bind(id).fetch_one(pool).await?)
}

/// "general link 'Label' for 'Template'" for log messages; the token stays out of the log.
pub async fn describe_link(pool: &SqlitePool, l: &PublicLink) -> AppResult<String> {
    let template = get_template(pool, &l.template_id).await?.name;
    Ok(if l.label.is_empty() { format!("general link for '{template}'") } else { format!("general link '{}' for '{template}'", l.label) })
}

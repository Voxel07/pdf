//! Signed documents as PDFs, rendered from the template and the stored values.

use chrono::NaiveDate;

use super::*;
use crate::models::*;
use crate::pdf::{self, AuditLine, DrawItem, DrawValue};
use crate::state::AppState;
use crate::util::*;

pub fn format_date(iso: &str, fmt: Option<&str>) -> String {
    let Ok(d) = NaiveDate::parse_from_str(iso, "%Y-%m-%d") else { return iso.to_string() };
    let fmt = fmt.unwrap_or("DD.MM.YYYY");
    fmt.replace("YYYY", &d.format("%Y").to_string())
        .replace("MM", &d.format("%m").to_string())
        .replace("DD", &d.format("%d").to_string())
}

/// Readable text for values that are not stored the way they are shown.
pub fn value_text(f: &Field, value: &str) -> Option<String> {
    if f.kind == FieldKind::Checkbox { Some("✓".into()) } else { date_text(f, value) }
}

/// The formatted date for date fields and for fields autofilled with the signing date.
pub fn date_text(f: &Field, value: &str) -> Option<String> {
    (f.kind == FieldKind::Date || f.autofill.as_deref() == Some("today")).then(|| format_date(value, f.format.as_deref()))
}

pub fn display_value(f: &Field, v: &FieldValue) -> Option<DrawValue> {
    match f.kind {
        FieldKind::Signature => v.image.clone().map(DrawValue::Image),
        FieldKind::Date => Some(DrawValue::Text(format_date(&v.value, f.format.as_deref()))),
        _ if v.value.is_empty() => None,
        FieldKind::Checkbox => Some(DrawValue::Check),
        _ => Some(DrawValue::Text(date_text(f, &v.value).unwrap_or_else(|| v.value.clone()))),
    }
}

pub(super) fn draw_items(t: &Template, values: &[FieldValue]) -> Vec<DrawItem> {
    values
        .iter()
        .filter_map(|v| {
            let f = t.fields.iter().find(|f| f.id == v.field_id)?;
            Some(DrawItem { field: f.clone(), value: display_value(f, v)? })
        })
        .collect()
}

pub async fn render_submission(state: &AppState, sub: &Submission) -> AppResult<(String, Vec<u8>)> {
    let t = get_template(&state.pool, &sub.template_id).await?;
    let r = render_submission_for(state, sub, &t).await?;
    Ok((r.filename, r.bytes))
}

pub struct Rendered {
    pub filename: String,
    pub bytes: Vec<u8>,
    pub person: Person,
    pub accounts: Vec<DiscordAccount>,
}

/// Renders a submission of the (already loaded) template `t`; also returns the person and
/// Discord accounts it loaded, so exports need no second lookup.
pub async fn render_submission_for(state: &AppState, sub: &Submission, t: &Template) -> AppResult<Rendered> {
    let person = get_person(&state.pool, &sub.person_id).await?;
    let values = load_values(&state.pool, &sub.id).await?;
    let rounds = load_rounds(&state.pool, &sub.id).await?;
    let accounts = discord_accounts(&state.pool, &person.id).await?;
    let template_doc = state.template_document(&t.id, &t.pdf_sha256).await?;

    let items = draw_items(t, &values);
    let audit = if state.cfg.audit_page {
        let mut lines = vec![
            AuditLine::Title("Signature certificate".into()),
            AuditLine::Kv("Document".into(), t.name.clone()),
            AuditLine::Kv("Submission".into(), sub.id.clone()),
            AuditLine::Kv("Signer".into(), person.name.clone()),
        ];
        if !accounts.is_empty() {
            lines.push(AuditLine::Kv(
                "Discord account(s)".into(),
                accounts
                    .iter()
                    .map(|a| match &a.username {
                        Some(u) => format!("{} ({u})", a.discord_id),
                        None => a.discord_id.clone(),
                    })
                    .collect::<Vec<_>>()
                    .join(", "),
            ));
        }
        lines.push(AuditLine::Kv("Status".into(), sub.status.clone()));
        if let Some(c) = &sub.completed_at {
            lines.push(AuditLine::Kv("Completed".into(), display_ts(c)));
        }
        let v = validity(t, sub);
        if let Some(u) = &v.valid_until {
            lines.push(AuditLine::Kv("Valid until".into(), display_ts(u)));
        }
        lines.push(AuditLine::Kv("Original SHA-256".into(), t.pdf_sha256.clone()));
        if let Some(src) = &sub.source {
            lines.push(AuditLine::Kv("Imported from".into(), src.clone()));
        }
        for (i, r) in rounds.iter().enumerate() {
            lines.push(AuditLine::Heading(format!("Round {} - {}", i + 1, display_ts(&r.created_at))));
            let secs: Vec<u32> = serde_json::from_str(&r.sections).unwrap_or_default();
            let names: Vec<String> = secs
                .iter()
                .map(|id| t.sections.iter().find(|s| s.id == *id).map(|s| s.name.clone()).unwrap_or(format!("#{id}")))
                .collect();
            lines.push(AuditLine::Kv("Sections".into(), names.join(", ")));
            lines.push(AuditLine::Kv("Name verified as".into(), r.signer_name.clone()));
            if !r.ip.is_empty() {
                lines.push(AuditLine::Kv("IP address".into(), r.ip.clone()));
            }
            if !r.user_agent.is_empty() {
                lines.push(AuditLine::Kv("User agent".into(), r.user_agent.clone()));
            }
            let filled: Vec<String> = values
                .iter()
                .filter(|v| v.round_id == r.id)
                .filter_map(|v| t.fields.iter().find(|f| f.id == v.field_id))
                .map(|f| f.name.clone())
                .collect();
            lines.push(AuditLine::Kv("Fields".into(), filled.join(", ")));
        }
        lines.push(AuditLine::Spacer);
        lines.push(AuditLine::Text(format!("Generated {} by pdfsign.", display_ts(&now()))));
        Some(lines)
    } else {
        None
    };
    let bytes = state.blocking(move || pdf::render(&template_doc, &items, audit.as_deref())).await??;
    let date = sub.completed_at.as_deref().unwrap_or(&sub.created_at);
    let date = parse_ts(date).ok_or_else(|| AppError::bad_request("document has an invalid completion date"))?.format("%Y-%m-%d");
    let suffix: String = sub.id.chars().take(8).collect();
    let filename = format!("{}_{}_{}.pdf", date, safe_filename(&person.name), safe_filename(&suffix));
    filename_component(&filename)?;
    Ok(Rendered { filename, bytes, person, accounts })
}

/// Renders the template with sample values so positions can be checked.
pub async fn render_sample(st: &AppState, t: &Template) -> AppResult<Vec<u8>> {
    let doc = st.template_document(&t.id, &t.pdf_sha256).await?;
    let sig = sample_signature();
    let items: Vec<DrawItem> = t
        .fields
        .iter()
        .map(|f| DrawItem {
            field: f.clone(),
            value: match f.kind {
                FieldKind::Signature => DrawValue::Image(sig.clone()),
                FieldKind::Checkbox => DrawValue::Check,
                FieldKind::Date => DrawValue::Text(format_date("2025-12-31", f.format.as_deref())),
                FieldKind::Number => DrawValue::Text("42".into()),
                FieldKind::Select => DrawValue::Text(f.options.first().cloned().unwrap_or_else(|| f.name.clone())),
                FieldKind::Text => DrawValue::Text(f.name.clone()),
            },
        })
        .collect();
    Ok(st.blocking(move || pdf::render(&doc, &items, None)).await??)
}

fn sample_signature() -> Vec<u8> {
    let mut img = image::RgbaImage::new(300, 100);
    for x in 10..290u32 {
        let y = (50.0 + 30.0 * ((x as f64) / 25.0).sin()) as u32;
        for dy in 0..4 {
            img.put_pixel(x, (y + dy).min(99), image::Rgba([20, 30, 120, 255]));
        }
    }
    let mut out = Vec::new();
    img.write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png).unwrap();
    out
}

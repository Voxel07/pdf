//! In-process regression tests for signing, reuse-or-create, revocation, and restore,
//! using a disposable data directory.

use std::collections::HashMap;
use std::path::PathBuf;

use crate::auth::ApiAccess;
use crate::models::*;
use crate::service::*;
use crate::state::{AppState, Config};
use crate::util::*;

pub(crate) struct Env {
    pub(crate) st: AppState,
    root: PathBuf,
}

impl Drop for Env {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

pub(crate) async fn env() -> Env {
    env_with_events(false).await
}

async fn env_with_events(events_enabled: bool) -> Env {
    env_with_calendar(events_enabled, None, None).await
}

async fn env_with_calendar(events_enabled: bool, url: Option<reqwest::Url>, token: Option<String>) -> Env {
    let root = std::env::temp_dir().join(format!("pdfsign-test-{}", random_token(12)));
    let cfg = Config {
        data_dir: root.join("data"),
        export_dir: root.join("export"),
        backup_dir: root.join("backups"),
        public_url: "http://localhost".into(),
        oidc: None,
        web_dir: root.join("web"),
        max_name_attempts: 10,
        audit_page: true,
        events_enabled,
        calendar_url: url,
        calendar_pdfsign_token: token,
        trusted_proxies: vec![],
    };
    Env { st: AppState::new(cfg).await.unwrap(), root }
}

/// Puts a current database back to what 0.1.2 left behind.
async fn undo_migration(st: &AppState) {
    sqlx::raw_sql("ALTER TABLE templates DROP COLUMN category; ALTER TABLE api_keys DROP COLUMN access;
                   ALTER TABLE api_keys DROP COLUMN expires_at; PRAGMA user_version = 0;")
        .execute(&st.pool).await.unwrap();
}

#[tokio::test]
async fn databases_are_upgraded_once_and_newer_ones_are_refused() {
    let e = env().await;
    let st = &e.st;
    let t = template(st, 1).await;
    let (_, key) = crate::auth::create_api_key(st, "bot", ApiAccess::Full, None, None).await.unwrap();
    sqlx::query("UPDATE templates SET sections = replace(sections, 'Recipient', 'Erste Partei')").execute(&st.pool).await.unwrap();
    crate::activity::error(&st.pool, "server", None, "GET /api/events/calendar/old-token.ics failed: calendar unreachable").await;
    undo_migration(st).await;
    let st = AppState::new(clone_config(&st.cfg)).await.unwrap();
    let migrated = get_template(&st.pool, &t.id).await.unwrap();
    assert_eq!(migrated.category, TemplateCategory::Standard);
    assert_eq!(migrated.fields, t.fields);
    assert_eq!(migrated.sections[0].name, "Section 1");
    let logged: (String, String) = sqlx::query_as("SELECT category, message FROM activity_log WHERE message LIKE '%calendar%'").fetch_one(&st.pool).await.unwrap();
    assert_eq!(logged, ("connection".into(), "GET /api/events/calendar/. failed: calendar unreachable".into()));
    // the bot's key works as before
    let (base, server) = http_app(st.clone()).await;
    let res = reqwest::Client::new().get(format!("{base}/api/v1/persons/123456")).bearer_auth(key).send().await.unwrap();
    assert_eq!(res.status(), 404);
    server.abort();

    // reopening does not repeat the steps: a section staff name like a placeholder stays
    sqlx::query("UPDATE templates SET sections = replace(sections, 'Section 1', 'First Party')").execute(&st.pool).await.unwrap();
    let st = AppState::new(clone_config(&st.cfg)).await.unwrap();
    assert_eq!(get_template(&st.pool, &t.id).await.unwrap().sections[0].name, "First Party");
    sqlx::raw_sql("PRAGMA user_version = 999").execute(&st.pool).await.unwrap();
    let err = AppState::new(clone_config(&st.cfg)).await.err().unwrap();
    assert!(format!("{err:#}").contains("newer pdfsign"), "{err:#}");
}

#[tokio::test]
async fn backups_from_before_the_schema_version_can_be_restored() {
    let e = env().await;
    let t = template(&e.st, 0).await;
    undo_migration(&e.st).await;
    let status = crate::backup::run_backup(&e.st, "test").await.unwrap();
    assert_eq!(status.last_ok, Some(true), "{:?}", status.last_error);
    let data_dir = e.root.join("restored");
    crate::backup::restore(&e.st.cfg.backup_dir.join(status.last_file.unwrap()), &data_dir, None, false, false).await.unwrap();
    let st = AppState::new(Config { data_dir, ..clone_config(&e.st.cfg) }).await.unwrap();
    assert_eq!(get_template(&st.pool, &t.id).await.unwrap().category, TemplateCategory::Standard);
}

fn clone_config(c: &Config) -> Config {
    Config {
        data_dir: c.data_dir.clone(),
        export_dir: c.export_dir.clone(),
        backup_dir: c.backup_dir.clone(),
        public_url: c.public_url.clone(),
        oidc: None,
        web_dir: c.web_dir.clone(),
        max_name_attempts: c.max_name_attempts,
        audit_page: c.audit_page,
        events_enabled: c.events_enabled,
        calendar_url: c.calendar_url.clone(),
        calendar_pdfsign_token: c.calendar_pdfsign_token.clone(),
        trusted_proxies: c.trusted_proxies.clone(),
    }
}

async fn http_app(state: AppState) -> (String, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let router = crate::app_router(state);
    let server = tokio::spawn(async move {
        axum::serve(listener, router.into_make_service_with_connect_info::<std::net::SocketAddr>()).await.unwrap()
    });
    (base, server)
}

async fn login_session(state: &AppState, role: &str) -> String {
    sqlx::query("INSERT INTO users (id, sub, username, role, created_at, last_login_at) VALUES (?, ?, ?, ?, '', '')")
        .bind(role).bind(role).bind(role).bind(role).execute(&state.pool).await.unwrap();
    sqlx::query("INSERT INTO user_sessions (token_hash, user_id, expires_at) VALUES (?, ?, '9999-01-01')")
        .bind(sha256_hex(role)).bind(role).execute(&state.pool).await.unwrap();
    format!("pdfsign_session={role}")
}

#[tokio::test]
async fn public_signing_survives_disabled_and_unavailable_events() {
    for enabled in [false, true] {
        let e = env_with_events(enabled).await;
        let st = &e.st;
        let (base, server) = http_app(st.clone()).await;
        let client = reqwest::Client::new();
        let staff = login_session(st, "staff").await;
        let attendee = login_session(st, "attendee").await;
        crate::activity::error(&st.pool, "connection", None, "GET /api/events/calendar/. failed: calendar unreachable").await;
        let health = client.get(format!("{base}/api/events/health")).send().await.unwrap();
        assert_eq!(health.status().as_u16(), if enabled { 503 } else { 404 });
        assert_eq!(client.get(format!("{base}/api/admin/events")).header("cookie", &staff).send().await.unwrap().status(), 404);
        assert_eq!(client.get(format!("{base}/api/admin/status")).header("cookie", attendee).send().await.unwrap().status(), 401);
        let status: serde_json::Value = client.get(format!("{base}/api/admin/status")).header("cookie", &staff)
            .send().await.unwrap().error_for_status().unwrap().json().await.unwrap();
        assert_eq!(status["calendar"]["status"], if enabled { "unavailable" } else { "disabled" });
        let entries = status["entries"].as_array().unwrap();
        assert_eq!(entries.len(), if enabled { 2 } else { 1 });
        assert!(entries.last().unwrap()["message"].as_str().unwrap().contains("/api/events/calendar/. failed:"));
        let activity: serde_json::Value = client.get(format!("{base}/api/admin/activity")).header("cookie", staff)
            .send().await.unwrap().error_for_status().unwrap().json().await.unwrap();
        assert_eq!(activity["entries"], serde_json::json!([]));
        assert_eq!(activity["categories"], serde_json::json!([]));
        assert_eq!(activity["errors_24h"], 0);
        let t = template(st, 0).await;
        let person = create_person(&st.pool, "Signer", None, None).await.unwrap();
        let (sub, _) = find_or_create_submission(&st.pool, &t, &person, true, None).await.unwrap();
        let url = format!("{base}/api/public/s/{}", sub.token);
        let response: serde_json::Value = client.post(format!("{url}/unlock"))
            .json(&serde_json::json!({"name": "Signer"})).send().await.unwrap().error_for_status().unwrap().json().await.unwrap();
        let session = response["session"].as_str().unwrap();
        let response: serde_json::Value = client.post(format!("{url}/submit")).header("x-session", session)
            .json(&serde_json::json!({"values": {"name": "Signer"}, "pdf_sha256": t.pdf_sha256})).send().await.unwrap().error_for_status().unwrap().json().await.unwrap();
        assert_eq!(response["status"], "completed");
        let pdf = client.get(format!("{url}/signed.pdf")).header("x-session", session)
            .send().await.unwrap().error_for_status().unwrap().bytes().await.unwrap();
        assert!(pdf.starts_with(b"%PDF-"));
        server.abort();
    }
}

#[tokio::test]
async fn signing_attempts_lock_atomically_and_qr_respects_the_lock() {
    let e = env().await;
    let t = template(&e.st, 1).await;
    let person = create_person(&e.st.pool, "Test Signer", None, Some("12345")).await.unwrap();
    let (sub, _) = find_or_create_submission(&e.st.pool, &t, &person, false, None).await.unwrap();
    sqlx::query("INSERT INTO public_links (id, template_id, token, created_at) VALUES ('test-link', ?, 'test-qr-token', ?)")
        .bind(&t.id).bind(now()).execute(&e.st.pool).await.unwrap();
    let (base, server) = http_app(e.st.clone()).await;
    let client = reqwest::Client::new();
    let unlock = format!("{base}/api/public/s/{}/unlock", sub.token);
    let answers = futures_join_all((0..16).map(|_| async {
        client.post(&unlock).json(&serde_json::json!({"name": "Different name"})).send().await.unwrap().status().as_u16()
    })).await;
    assert_eq!(answers.iter().filter(|&&status| status == 403).count(), 10, "{answers:?}");
    assert_eq!(answers.iter().filter(|&&status| status == 423).count(), 6, "{answers:?}");
    assert_eq!(get_submission(&e.st.pool, &sub.id).await.unwrap().failed_attempts, 10);
    assert_eq!(client.post(format!("{base}/api/public/p/test-qr-token/identify"))
        .json(&serde_json::json!({"name": person.name, "zip": "12345"})).send().await.unwrap().status(), 423);
    assert_eq!(sqlx::query_scalar::<_, i64>("SELECT count(*) FROM signer_sessions").fetch_one(&e.st.pool).await.unwrap(), 0);
    server.abort();
}

#[tokio::test]
async fn administrators_can_revoke_all_sessions_for_a_user() {
    let e = env().await;
    let admin = login_session(&e.st, "admin").await;
    let staff = login_session(&e.st, "staff").await;
    let (base, server) = http_app(e.st.clone()).await;
    let client = reqwest::Client::new();
    let sessions = format!("{base}/api/admin/users/staff/sessions");
    assert_eq!(client.delete(&sessions).header("cookie", &staff).send().await.unwrap().status(), 403);
    let response: serde_json::Value = client.delete(sessions).header("cookie", &admin)
        .send().await.unwrap().error_for_status().unwrap().json().await.unwrap();
    assert_eq!(response["revoked"], 1);
    assert_eq!(client.get(format!("{base}/api/admin/me")).header("cookie", &staff).send().await.unwrap().status(), 401);
    assert_eq!(client.get(format!("{base}/api/admin/me")).header("cookie", &admin).send().await.unwrap().status(), 200);
    server.abort();
}

#[tokio::test]
#[ignore = "requires a disposable calendar service; see calendar/README.md"]
async fn event_access_and_calendar_share_the_calendar_database() {
    use serde_json::{json, Value};

    let calendar_origin = std::env::var("PDFSIGN_TEST_CALENDAR_URL").unwrap();
    let calendar_token = std::env::var("PDFSIGN_TEST_CALENDAR_TOKEN").unwrap();
    let calendar_admin_token = std::env::var("PDFSIGN_TEST_CALENDAR_ADMIN_TOKEN").unwrap();
    let e = env_with_calendar(true, Some(calendar_origin.parse().unwrap()), Some(calendar_token.clone())).await;
    let staff = login_session(&e.st, "staff").await;
    let admin = login_session(&e.st, "admin").await;
    let attendee = login_session(&e.st, "attendee").await;
    let (_, signing_key) = crate::auth::create_api_key(&e.st, "signing", ApiAccess::Full, None, None).await.unwrap();
    let (base, server) = http_app(e.st.clone()).await;
    let client = reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).build().unwrap();
    let staff_events = format!("{base}/api/admin/events");
    let api_events = format!("{base}/api/events/v1/events");
    let credentials = format!("{staff_events}/credentials");
    assert_eq!(client.get(format!("{base}/api/events/health")).send().await.unwrap().status(), 204);
    assert_eq!(client.get(&staff_events).send().await.unwrap().status(), 404);
    assert_eq!(client.get(&api_events).bearer_auth(&signing_key).send().await.unwrap().status(), 401);
    assert_eq!(client.get(&api_events).header("cookie", &staff).send().await.unwrap().status(), 401);
    assert_eq!(client.get(format!("{base}/api/admin/templates")).header("cookie", &attendee).send().await.unwrap().status(), 401);
    assert_eq!(client.get(&credentials).header("cookie", &staff).send().await.unwrap().status(), 403);

    let issue = |name: &str, scope: &str| {
        client.post(&credentials).header("cookie", &admin).json(&json!({"name": name, "scope": scope})).send()
    };
    let read: Value = issue("Calendar bridge", "read").await.unwrap().error_for_status().unwrap().json().await.unwrap();
    let read = read["secret"].as_str().unwrap();
    let write: Value = issue("Event creator", "write").await.unwrap().error_for_status().unwrap().json().await.unwrap();
    let write = write["secret"].as_str().unwrap();
    let calendar: Value = issue("Office calendar", "calendar").await.unwrap().error_for_status().unwrap().json().await.unwrap();
    let calendar_path = reqwest::Url::parse(calendar["secret"].as_str().unwrap()).unwrap();
    let calendar_url = format!("{base}{}", calendar_path.path());

    let event = json!({
        "title": "Club, meetup",
        "description": format!("First line\nSecond; {}", "é".repeat(50)),
        "location": "HQ",
        "starts_at": "2090-04-22T18:00:00+02:00",
        "ends_at": "2090-04-22T19:00:00+02:00"
    });
    assert_eq!(client.post(&staff_events).header("cookie", &attendee).json(&event).send().await.unwrap().status(), 404);
    assert_eq!(client.post(&api_events).bearer_auth(read).json(&event).send().await.unwrap().status(), 403);
    let create = |input: &Value| client.post(&api_events).bearer_auth(write).header("idempotency-key", "club-meetup").json(input).send();
    let created = create(&event).await.unwrap();
    assert_eq!(created.status(), 201);
    let created: Value = created.json().await.unwrap();
    let duplicate = create(&event).await.unwrap();
    assert_eq!(duplicate.status(), 200);
    assert_eq!(duplicate.json::<Value>().await.unwrap()["id"], created["id"]);
    let mut changed = event.clone();
    changed["title"] = json!("Other title");
    assert_eq!(create(&changed).await.unwrap().status(), 409);
    assert_eq!(created["starts_at"], "2090-04-22T16:00:00Z");
    assert_eq!(created["phase"], "upcoming");
    let id = created["id"].as_str().unwrap();
    let standalone = format!("{calendar_origin}/api/v1/events");
    let direct: Value = client.get(format!("{standalone}/{id}")).bearer_auth(&calendar_admin_token)
        .send().await.unwrap().error_for_status().unwrap().json().await.unwrap();
    assert_eq!(direct["title"], event["title"]);
    let all_day: Value = client.post(&standalone).bearer_auth(&calendar_admin_token).json(&json!({
        "title": "Calendar UI event", "all_day": true, "starts_at": "2090-05-01", "ends_at": "2090-05-02"
    })).send().await.unwrap().error_for_status().unwrap().json().await.unwrap();
    let all_day_id = all_day["id"].as_str().unwrap();
    let detail: Value = client.get(format!("{api_events}/{all_day_id}")).bearer_auth(read)
        .send().await.unwrap().error_for_status().unwrap().json().await.unwrap();
    assert_eq!(detail["all_day"], true);
    assert_eq!(detail["starts_at"], "2090-05-01");
    let updated = client.patch(format!("{standalone}/{id}")).bearer_auth(&calendar_admin_token)
        .header("if-match", "\"0\"").json(&json!({"location": "New HQ"}))
        .send().await.unwrap();
    assert_eq!(updated.status(), 200);
    let rsvp_url = format!("{calendar_origin}/internal/pdfsign/session/events/{id}/rsvp");
    let respond = |response: &str| client.put(&rsvp_url).bearer_auth(&calendar_token)
        .header("X-Pdfsign-User", sha256_hex("attendee")).json(&json!({"response": response})).send();
    assert_eq!(respond("maybe").await.unwrap().status(), 200);
    let going: Value = respond("going").await.unwrap().error_for_status().unwrap().json().await.unwrap();
    assert_eq!(going["my_rsvp"], "going");
    let view: Value = client.get(format!("{api_events}/{id}")).bearer_auth(read).send().await.unwrap().error_for_status().unwrap().json().await.unwrap();
    assert_eq!(view["going"], 1);
    assert_eq!(view["maybe"], 0);
    assert!(view.get("my_rsvp").is_none());
    assert_eq!(client.get(&staff_events).bearer_auth(read).send().await.unwrap().status(), 404);

    let mut cancelled = event.clone();
    cancelled["revision"] = json!(1);
    cancelled["status"] = json!("cancelled");
    let update = || client.put(format!("{api_events}/{id}")).bearer_auth(write).json(&cancelled).send();
    assert_eq!(update().await.unwrap().status(), 200);
    assert_eq!(update().await.unwrap().status(), 409);
    assert_eq!(respond("declined").await.unwrap().status(), 409);
    let direct: Value = client.get(format!("{standalone}/{id}")).bearer_auth(&calendar_admin_token)
        .send().await.unwrap().error_for_status().unwrap().json().await.unwrap();
    assert_eq!(direct["status"], "cancelled");
    assert_eq!(direct["revision"], 2);

    let feed = client.get(&calendar_url).send().await.unwrap().error_for_status().unwrap();
    assert_eq!(feed.headers()["content-type"], "text/calendar; charset=utf-8");
    assert_eq!(feed.headers()["cache-control"], "no-store");
    let feed = feed.text().await.unwrap();
    assert!(feed.contains("SUMMARY:Club\\, meetup\r\n"));
    assert!(feed.contains("DESCRIPTION:First line\\nSecond\\; "));
    assert!(feed.contains("SEQUENCE:2\r\n"));
    assert!(feed.contains("STATUS:CANCELLED\r\n"));
    assert!(feed.contains("DTSTART;VALUE=DATE:20900501\r\n"));
    assert!(feed.split("\r\n").all(|line| line.len() <= 75));
    let revoked = client.delete(format!("{credentials}/{}", calendar["id"].as_str().unwrap()))
        .header("cookie", &admin).send().await.unwrap();
    assert_eq!(revoked.status(), 204);
    assert_eq!(client.get(calendar_url).send().await.unwrap().status(), 404);
    assert_eq!(client.delete(format!("{standalone}/{all_day_id}")).bearer_auth(&calendar_admin_token)
        .send().await.unwrap().status(), 204);
    assert_eq!(client.get(format!("{api_events}/{all_day_id}")).bearer_auth(read)
        .send().await.unwrap().status(), 404);
    assert_eq!(sqlx::query_scalar::<_, i64>("SELECT count(*) FROM sqlite_schema WHERE name IN ('events', 'event_rsvps', 'event_credentials')")
        .fetch_one(&e.st.pool).await.unwrap(), 0);

    let snapshot = format!("{calendar_origin}/internal/pdfsign/backup");
    assert_eq!(client.get(snapshot).bearer_auth(&calendar_admin_token).send().await.unwrap().status(), 404);
    let backup = crate::backup::run_backup(&e.st, "calendar integration test").await.unwrap();
    assert_eq!(backup.last_ok, Some(true), "{:?}", backup.last_error);
    let archive = e.st.cfg.backup_dir.join(backup.last_file.unwrap());
    let signing_dir = e.root.join("restored-signing");
    let calendar_dir = e.root.join("restored-calendar");
    assert!(crate::backup::restore(&archive, &signing_dir, None, false, false).await.is_err());
    let restore = crate::backup::restore(&archive, &signing_dir, Some(&calendar_dir), false, false).await.unwrap();
    assert!(restore.calendar_restored);
    let db = sqlx::SqlitePool::connect(&format!("sqlite://{}", calendar_dir.join("calendar.sqlite").display())).await.unwrap();
    assert_eq!(sqlx::query_scalar::<_, String>("SELECT status FROM events WHERE id = ?").bind(id).fetch_one(&db).await.unwrap(), "cancelled");
    assert_eq!(sqlx::query_scalar::<_, i64>("SELECT count(*) FROM event_rsvps WHERE event_id = ?").bind(id).fetch_one(&db).await.unwrap(), 1);
    assert_eq!(sqlx::query_scalar::<_, i64>("SELECT count(*) FROM event_credentials").fetch_one(&db).await.unwrap(), 0);
    db.close().await;
    server.abort();
}

fn text_field(id: &str, section: u32, y: f64) -> Field {
    Field {
        id: id.into(), name: id.into(), kind: FieldKind::Text, required: true, section, page: 0,
        x: 0.1, y, w: 0.3, h: 0.04, options: vec![], font_size: None, format: None,
        autofill: None, min: None, max: None, placeholder: None, source_ref: None,
    }
}

#[tokio::test]
async fn admin_deletion_scopes_and_permissions() {
    let e = env().await;
    let st = &e.st;
    let t = template(st, 0).await;
    let other = template(st, 0).await;
    let p = create_person(&st.pool, "Signer", None, None).await.unwrap();
    let (first, _) = find_or_create_submission(&st.pool, &t, &p, true, None).await.unwrap();
    let (second, _) = find_or_create_submission(&st.pool, &t, &p, true, None).await.unwrap();
    let (third, _) = find_or_create_submission(&st.pool, &other, &p, true, None).await.unwrap();
    for sub in [&first, &second] {
        let h = session(st, sub).await;
        sign(st, sub, &t, &p, &h, &[("name", "Signer")]).await.unwrap();
    }
    for role in ["staff", "admin"] {
        sqlx::query("INSERT INTO users (id, sub, username, role, created_at, last_login_at) VALUES (?, ?, ?, ?, '', '')")
            .bind(role).bind(role).bind(role).bind(role).execute(&st.pool).await.unwrap();
        sqlx::query("INSERT INTO user_sessions (token_hash, user_id, expires_at) VALUES (?, ?, '9999-01-01')").bind(sha256_hex(role)).bind(role).execute(&st.pool).await.unwrap();
    }
    sqlx::query("INSERT INTO public_links (id, template_id, token, created_at) VALUES ('qr', ?, 'link', '')")
        .bind(&t.id).execute(&st.pool).await.unwrap();
    let app = axum::Router::new().nest("/api/admin", crate::routes::admin::router())
        .layer(axum::middleware::from_fn_with_state(st.clone(), crate::backup::write_gate)).with_state(st.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/api/admin", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = reqwest::Client::new();
    let delete = |path: &str, role: &str| client.delete(format!("{base}/{path}")).header("cookie", format!("pdfsign_session={role}"));
    let submission = format!("submissions/{}", first.id);
    let permanent = format!("templates/{}/permanent", t.id);
    let confirm = serde_json::json!({ "confirmation": "DELETE ALL DATA" });
    for path in [submission.as_str(), permanent.as_str(), "data"] {
        assert_eq!(delete(path, "staff").json(&confirm).send().await.unwrap().status(), 403);
    }
    assert_eq!(delete("data", "admin").json(&serde_json::json!({"confirmation": "no"})).send().await.unwrap().status(), 400);
    assert_eq!(delete(&submission, "admin").send().await.unwrap().status(), 200);
    assert!(load_values(&st.pool, &first.id).await.unwrap().is_empty());
    assert!(load_rounds(&st.pool, &first.id).await.unwrap().is_empty());
    assert!(submission_by_token(&st.pool, &first.token).await.is_err());
    assert!(get_submission(&st.pool, &second.id).await.is_ok());

    assert_eq!(delete(&format!("templates/{}", t.id), "staff").send().await.unwrap().status(), 200);
    assert!(get_template(&st.pool, &t.id).await.unwrap().archived);
    assert!(st.template_pdf_path(&t.id).exists());
    assert_eq!(delete(&permanent, "admin").send().await.unwrap().status(), 200);
    assert!(!st.template_pdf_path(&t.id).exists());
    assert!(get_submission(&st.pool, &second.id).await.is_err());
    assert_eq!(sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM public_links").fetch_one(&st.pool).await.unwrap(), 0);
    assert!(get_submission(&st.pool, &third.id).await.is_ok());
    assert!(st.template_pdf_path(&other.id).exists());

    crate::auth::create_api_key(st, "bot", ApiAccess::Full, None, None).await.unwrap();
    sqlx::query("INSERT INTO settings VALUES ('test', 'data')").execute(&st.pool).await.unwrap();
    st.import.lock().unwrap().running = true;
    assert_eq!(delete("data", "admin").json(&confirm).send().await.unwrap().status(), 409);
    st.import.lock().unwrap().running = false;
    let orphan = st.template_pdf_path(&new_id());
    std::fs::write(&orphan, b"previous upload").unwrap();
    assert_eq!(delete("data", "admin").json(&confirm).send().await.unwrap().status(), 200);
    assert!(!orphan.exists());
    assert!(!st.template_pdf_path(&other.id).exists());
    assert_eq!(delete("data", "admin").json(&confirm).send().await.unwrap().status(), 401);
    for count in ["SELECT count(*) FROM users", "SELECT count(*) FROM templates", "SELECT count(*) FROM submissions",
                  "SELECT count(*) FROM persons", "SELECT count(*) FROM api_keys", "SELECT count(*) FROM settings",
                  "SELECT count(*) FROM activity_log", "SELECT count(*) FROM signer_sessions", "SELECT count(*) FROM deleted_template_pdfs"] {
        assert_eq!(sqlx::query_scalar::<_, i64>(count).fetch_one(&st.pool).await.unwrap(), 0, "{count}");
    }
    assert!(template(st, 0).await.id != other.id);
    server.abort();
}

/// A recipient section (required) plus `rows` optional rows, one text field each.
async fn template(st: &AppState, rows: u32) -> Template {
    let mut sections = vec![Section { id: 0, name: "Recipient".into(), required: true }];
    let mut fields = vec![text_field("name", 0, 0.05)];
    for r in 1..=rows {
        sections.push(Section { id: r, name: format!("Row {r}"), required: false });
        fields.push(text_field(&format!("item{r}"), r, 0.05 + r as f64 * 0.05));
    }
    create_template(st, "Equipment", &crate::pdf::tests::blank_pdf(), fields, sections, None).await.unwrap()
}

async fn set_template_category(st: &AppState, t: &Template, category: TemplateCategory) -> Template {
    let change = serde_json::from_value(serde_json::json!({ "category": category })).unwrap();
    update_template(st, &t.id, change).await.unwrap()
}

#[tokio::test]
async fn people_pages_and_group_requirements_use_person_identity() {
    use reqwest::Method;
    use serde_json::{json, Value};
    let e = env().await;
    let st = &e.st;
    let t = template(st, 0).await;
    sqlx::query("UPDATE templates SET validity_days = 30 WHERE id = ?").bind(&t.id).execute(&st.pool).await.unwrap();
    // Identical names and update times exercise both pagination tie-breakers.
    sqlx::raw_sql("WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<106)
        INSERT INTO persons (id, name, name_key, created_at) SELECT printf('p%03d',i), 'Alex Lee', 'alex lee', '' FROM n;")
        .execute(&st.pool).await.unwrap();
    sqlx::query("INSERT INTO submissions (id, token, template_id, person_id, status, created_at, updated_at)
        SELECT id, id, ?, id, 'pending', '', '' FROM persons WHERE id != 'p001'")
        .bind(&t.id).execute(&st.pool).await.unwrap();
    sqlx::query("UPDATE submissions SET status = 'completed', completed_at = ? WHERE id = 'p002'")
        .bind(now()).execute(&st.pool).await.unwrap();
    sqlx::raw_sql("UPDATE submissions SET status = 'completed', completed_at = '2001-01-01T00:00:00Z' WHERE id = 'p003';
        UPDATE submissions SET status = 'revoked' WHERE id = 'p004';
        INSERT INTO users (id, sub, username, role, created_at, last_login_at) VALUES ('tester','tester','tester','staff','','');")
        .execute(&st.pool).await.unwrap();
    sqlx::query("INSERT INTO user_sessions (token_hash, user_id, expires_at) VALUES (?, 'tester', '9999-01-01')").bind(sha256_hex("test-session")).execute(&st.pool).await.unwrap();
    let app = crate::routes::admin::router().with_state(st.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = reqwest::Client::new();
    let send = |method: Method, path: String, body: Value| {
        let req = client.request(method, format!("{base}/{path}")).header("cookie", "pdfsign_session=test-session").json(&body);
        async move { req.send().await.unwrap().error_for_status().unwrap().json::<Value>().await.unwrap() }
    };
    for (path, key, expected) in [("persons", "sort_key", 106), ("submissions", "updated_at", 105)] {
        let mut cursor = String::new();
        let mut seen = std::collections::HashSet::new();
        for expected_size in [50, 50, expected - 100] {
            let result = send(Method::GET, format!("{path}?limit=50{cursor}"), Value::Null).await;
            let batch = result.as_array().unwrap();
            assert_eq!(batch.len(), expected_size);
            for item in batch { assert!(seen.insert(item["id"].as_str().unwrap().to_owned())); }
            let last = batch.last().unwrap();
            cursor = format!("&after_key={}&after_id={}", last[key].as_str().unwrap(), last["id"].as_str().unwrap());
        }
    }
    let group = send(Method::POST, "groups".into(), json!({"name":"Crew"})).await;
    let group_id = group["id"].as_str().unwrap();
    for person in ["p001", "p002", "p003", "p004", "p005", "p005"] {
        send(Method::PUT, format!("groups/{group_id}/members/{person}"), Value::Null).await;
    }
    let report = format!("groups/{group_id}/requirements");
    let required = format!("{report}/{}", t.id);
    send(Method::PUT, required.clone(), Value::Null).await;
    let result = send(Method::GET, report.clone(), Value::Null).await;
    let missing: Vec<_> = result[0]["missing"].as_array().unwrap().iter().map(|p| p["id"].as_str().unwrap()).collect();
    assert_eq!(missing, ["p001", "p003", "p004", "p005"]); // absent, expired, revoked, pending
    let reasons: Vec<_> = result[0]["missing"].as_array().unwrap().iter().map(|p| p["status"].as_str().unwrap()).collect();
    assert_eq!(reasons, ["unissued", "expired", "revoked", "pending"]);
    let scoped = send(Method::GET, "submissions?person_id=p003&status=expired&limit=50".into(), Value::Null).await;
    assert_eq!(scoped.as_array().unwrap().len(), 1);
    assert_eq!(scoped[0]["person_id"], "p003");
    assert_eq!(scoped[0]["status"], "expired");
    send(Method::DELETE, format!("groups/{group_id}/members/p005"), Value::Null).await;
    merge_persons(&st.pool, "p001", "p006").await.unwrap();
    let result = send(Method::GET, report.clone(), Value::Null).await;
    let missing: Vec<_> = result[0]["missing"].as_array().unwrap().iter().map(|p| p["id"].as_str().unwrap()).collect();
    assert_eq!(missing, ["p003", "p004", "p006"]);
    send(Method::DELETE, required, Value::Null).await;
    assert_eq!(send(Method::GET, report, Value::Null).await, json!([]));
    server.abort();
}

async fn session(st: &AppState, sub: &Submission) -> String {
    let hash = sha256_hex(random_token(32));
    sqlx::query("INSERT INTO signer_sessions (token_hash, submission_id, expires_at) VALUES (?, ?, ?)")
        .bind(&hash)
        .bind(&sub.id)
        .bind((chrono::Utc::now() + chrono::Duration::hours(1)).to_rfc3339())
        .execute(&st.pool)
        .await
        .unwrap();
    hash
}

async fn sign(st: &AppState, sub: &Submission, t: &Template, p: &Person, hash: &str, values: &[(&str, &str)]) -> AppResult<Submission> {
    let input: HashMap<String, String> = values.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
    submit_round(st, sub, t, p, &input, SubmitContext { signer_name: &p.name, ip: "", user_agent: "test", session_hash: hash }).await
        .map(|(submission, _)| submission)
}

#[tokio::test]
async fn competing_rounds_commit_once_and_independent_rows_both_commit() {
    let e = env().await;
    let st = &e.st;
    let t = template(st, 3).await;
    let t = set_template_category(st, &t, TemplateCategory::Handout).await;
    let p = create_person(&st.pool, "Anna Schmidt", None, Some("12345")).await.unwrap();
    let (sub, created) = find_or_create_submission(&st.pool, &t, &p, false, None).await.unwrap();
    assert!(created);
    let h = session(st, &sub).await;

    // required section missing -> rejected, nothing stored
    assert!(sign(st, &sub, &t, &p, &h, &[("item1", "x")]).await.is_err());
    let first = sign(st, &sub, &t, &p, &h, &[("name", "Anna"), ("item1", "Helmet")]).await.unwrap();
    assert_eq!(first.status, "completed");
    let completed_at = first.completed_at.clone();

    // two requests for the same row, both validated against the same snapshot
    let (a, b) = tokio::join!(
        sign(st, &first, &t, &p, &h, &[("item2", "Radio A")]),
        sign(st, &first, &t, &p, &h, &[("item2", "Radio B")]),
    );
    assert!(a.is_ok() != b.is_ok(), "exactly one competing round must commit");
    let loser = a.as_ref().err().or(b.as_ref().err()).unwrap();
    assert_eq!(loser.code, "already_signed");
    let rounds = load_rounds(&st.pool, &sub.id).await.unwrap();
    assert_eq!(rounds.iter().filter(|r| r.sections == "[2]").count(), 1);
    let item2 = load_values(&st.pool, &sub.id).await.unwrap().into_iter().find(|v| v.field_id == "item2").unwrap();
    let winner = if a.is_ok() { "Radio A" } else { "Radio B" };
    assert_eq!(item2.value, winner);
    assert_eq!(item2.round_id, rounds.iter().find(|r| r.sections == "[2]").unwrap().id);

    // a signed row stays locked
    assert!(sign(st, &first, &t, &p, &h, &[("item1", "changed")]).await.is_err());

    // a continuation keeps the original completion time
    let (c,) = (sign(st, &first, &t, &p, &h, &[("item3", "Lamp")]).await.unwrap(),);
    assert_eq!(c.completed_at, completed_at);
}

#[tokio::test]
async fn independent_optional_rows_can_be_signed_concurrently() {
    let e = env().await;
    let st = &e.st;
    let t = template(st, 2).await;
    let t = set_template_category(st, &t, TemplateCategory::Handout).await;
    let p = create_person(&st.pool, "Ben Meyer", None, None).await.unwrap();
    let (sub, _) = find_or_create_submission(&st.pool, &t, &p, false, None).await.unwrap();
    let h = session(st, &sub).await;
    let sub = sign(st, &sub, &t, &p, &h, &[("name", "Ben")]).await.unwrap();
    let (a, b) = tokio::join!(sign(st, &sub, &t, &p, &h, &[("item1", "A")]), sign(st, &sub, &t, &p, &h, &[("item2", "B")]));
    a.unwrap();
    b.unwrap();
    assert_eq!(load_rounds(&st.pool, &sub.id).await.unwrap().len(), 3);
}

#[tokio::test]
async fn completed_documents_follow_the_current_template_category() {
    let e = env().await;
    let st = &e.st;
    let t = template(st, 2).await;
    let p = create_person(&st.pool, "Alex Wolf", None, None).await.unwrap();
    let (sub, _) = find_or_create_submission(&st.pool, &t, &p, false, None).await.unwrap();
    let h = session(st, &sub).await;
    let sub = sign(st, &sub, &t, &p, &h, &[("name", "Alex Wolf")]).await.unwrap();
    let item = &[("item1", "Helmet")];
    assert_eq!(sign(st, &sub, &t, &p, &h, item).await.unwrap_err().code, "document_completed");
    assert_eq!(load_rounds(&st.pool, &sub.id).await.unwrap().len(), 1);

    let handout = set_template_category(st, &t, TemplateCategory::Handout).await;
    let continued = sign(st, &sub, &handout, &p, &h, item).await.unwrap();
    assert_eq!(continued.completed_at, sub.completed_at);
    assert_eq!(continued.status, "completed");
    assert_eq!(sign(st, &sub, &handout, &p, &h, &[("name", "Changed")]).await.unwrap_err().code, "already_signed");

    set_template_category(st, &handout, TemplateCategory::Standard).await;
    assert_eq!(sign(st, &sub, &handout, &p, &h, &[("item2", "Radio")]).await.unwrap_err().code, "document_completed");
    assert_eq!(load_rounds(&st.pool, &sub.id).await.unwrap().len(), 2);
}

#[tokio::test]
async fn checkboxes_and_the_preview_follow_the_submit_rules() {
    let e = env().await;
    let st = &e.st;
    let t = template(st, 0).await;
    let mut fields = t.fields.clone();
    fields.push(Field { kind: FieldKind::Checkbox, ..text_field("agree", 0, 0.4) });
    fields.push(Field { kind: FieldKind::Checkbox, required: false, ..text_field("news", 0, 0.5) });
    let update = |fields: &[Field]| serde_json::from_value(serde_json::json!({ "validity_days": null, "fields": fields })).unwrap();
    let mut autofilled = fields.clone();
    autofilled[1].autofill = Some("today".into());
    assert!(update_template(st, &t.id, update(&autofilled)).await.is_err());
    let t = update_template(st, &t.id, update(&fields)).await.unwrap();
    let p = create_person(&st.pool, "Rosa Lang", None, None).await.unwrap();
    let (sub, _) = find_or_create_submission(&st.pool, &t, &p, false, None).await.unwrap();
    let h = session(st, &sub).await;
    let input = |values: &[(&str, &str)]| values.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect::<HashMap<_, _>>();

    // a required checkbox must be ticked, and "false" is not a value
    for values in [&[("name", "Rosa Lang")][..], &[("name", "Rosa Lang"), ("agree", "false")]] {
        assert_eq!(preview_round(st, &sub, &t, &p, &input(values)).await.unwrap_err().status.as_u16(), 400);
        assert!(sign(st, &sub, &t, &p, &h, values).await.is_err());
    }
    let values = [("name", "Rosa Lang"), ("agree", "true")];
    let preview = preview_round(st, &sub, &t, &p, &input(&values)).await.unwrap();
    assert_eq!(crate::pdf::page_count(&preview).unwrap(), 1);
    assert!(load_values(&st.pool, &sub.id).await.unwrap().is_empty(), "a preview stores nothing");
    assert_eq!(get_submission(&st.pool, &sub.id).await.unwrap().status, "pending");

    let sub = sign(st, &sub, &t, &p, &h, &values).await.unwrap();
    let stored = load_values(&st.pool, &sub.id).await.unwrap();
    assert_eq!(stored.iter().find(|v| v.field_id == "agree").unwrap().value, CHECKED);
    assert!(!stored.iter().any(|v| v.field_id == "news"));
    render_submission(st, &sub).await.unwrap();
    assert_eq!(preview_round(st, &sub, &t, &p, &input(&values)).await.unwrap_err().code, "already_signed");
}

#[tokio::test]
async fn revocation_wins_over_a_racing_first_round() {
    let e = env().await;
    let st = &e.st;
    let t = template(st, 0).await;
    let p = create_person(&st.pool, "Cem Yilmaz", None, None).await.unwrap();
    for _ in 0..20 {
        let (sub, _) = find_or_create_submission(&st.pool, &t, &p, true, None).await.unwrap();
        let h = session(st, &sub).await;
        let (signed, revoked) = tokio::join!(sign(st, &sub, &t, &p, &h, &[("name", "Cem")]), revoke_submission(&st.pool, &sub.id));
        revoked.unwrap();
        let now = get_submission(&st.pool, &sub.id).await.unwrap();
        assert_eq!(now.status, "revoked", "a round must not un-revoke a document");
        // with the session gone, nothing more is accepted
        let late = sign(st, &now, &t, &p, &h, &[("name", "Cem")]).await;
        assert!(late.is_err());
        let rounds = load_rounds(&st.pool, &sub.id).await.unwrap().len();
        assert_eq!(rounds, signed.is_ok() as usize);
    }
}

#[tokio::test]
async fn rotated_token_invalidates_running_sessions() {
    let e = env().await;
    let st = &e.st;
    let t = template(st, 0).await;
    let p = create_person(&st.pool, "Dana Kraus", None, None).await.unwrap();
    let (sub, _) = find_or_create_submission(&st.pool, &t, &p, false, None).await.unwrap();
    let h = session(st, &sub).await;
    rotate_submission_token(&st.pool, &sub.id).await.unwrap();
    let err = sign(st, &sub, &t, &p, &h, &[("name", "Dana")]).await.unwrap_err();
    assert_eq!(err.code, "session_expired");
    assert_eq!(get_submission(&st.pool, &sub.id).await.unwrap().status, "pending");
}

#[tokio::test]
async fn concurrent_reuse_or_create_yields_one_submission() {
    let e = env().await;
    let st = &e.st;
    let t = template(st, 0).await;
    let p = create_person(&st.pool, "Eva Lang", None, None).await.unwrap();
    let calls = (0..8).map(|_| find_or_create_submission(&st.pool, &t, &p, false, None));
    let results = futures_join_all(calls).await;
    let ids: std::collections::BTreeSet<String> = results.into_iter().map(|r| r.unwrap().0.id).collect();
    assert_eq!(ids.len(), 1);
    // force_new still creates a separate document
    let (forced, created) = find_or_create_submission(&st.pool, &t, &p, true, None).await.unwrap();
    assert!(created && !ids.contains(&forced.id));
}

async fn futures_join_all<F: std::future::Future>(fs: impl Iterator<Item = F>) -> Vec<F::Output> {
    let mut set = Vec::new();
    for f in fs {
        set.push(f);
    }
    let mut out = Vec::new();
    // poll all futures concurrently on one task
    let mut pinned: Vec<_> = set.into_iter().map(Box::pin).collect();
    let mut done: Vec<Option<F::Output>> = (0..pinned.len()).map(|_| None).collect();
    std::future::poll_fn(|cx| {
        let mut pending = false;
        for (i, f) in pinned.iter_mut().enumerate() {
            if done[i].is_none() {
                match f.as_mut().poll(cx) {
                    std::task::Poll::Ready(v) => done[i] = Some(v),
                    std::task::Poll::Pending => pending = true,
                }
            }
        }
        if pending { std::task::Poll::Pending } else { std::task::Poll::Ready(()) }
    })
    .await;
    out.extend(done.into_iter().map(Option::unwrap));
    out
}

#[tokio::test]
async fn restore_is_validated_and_keeps_current_data_on_failure() {
    let e = env().await;
    let st = &e.st;
    let t = template(st, 1).await;
    let p = create_person(&st.pool, "Finn Vogel", None, None).await.unwrap();
    let (sub, _) = find_or_create_submission(&st.pool, &t, &p, false, None).await.unwrap();
    let h = session(st, &sub).await;
    sign(st, &sub, &t, &p, &h, &[("name", "Finn")]).await.unwrap();
    login_session(st, "admin").await;
    crate::auth::create_api_key(st, "backup test", ApiAccess::Full, None, None).await.unwrap();
    sqlx::query("INSERT INTO public_links (id, template_id, token, created_at) VALUES ('qr', ?, 'old-qr', ?)")
        .bind(&t.id).bind(now()).execute(&st.pool).await.unwrap();

    let status = crate::backup::run_backup(st, "test").await.unwrap();
    assert_eq!(status.last_ok, Some(true), "{:?}", status.last_error);
    let archive = st.cfg.backup_dir.join(status.last_file.unwrap());

    // Restoring keeps the signed record and templates and retires access granted before the restore.
    let fresh = e.root.join("fresh");
    assert!(crate::backup::restore(&archive, &fresh, None, false, false).await.unwrap().signing_previous.is_none());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&archive).unwrap().permissions().mode() & 0o077, 0);
    }
    assert!(fresh.join("templates").join(format!("{}.pdf", t.id)).is_file());
    let restored = sqlx::SqlitePool::connect(&format!("sqlite://{}", fresh.join("pdfsign.db").display())).await.unwrap();
    for query in ["SELECT count(*) FROM signer_sessions", "SELECT count(*) FROM user_sessions", "SELECT count(*) FROM api_keys"] {
        assert_eq!(sqlx::query_scalar::<_, i64>(query).fetch_one(&restored).await.unwrap(), 0);
    }
    let restored_sub: Submission = get_submission(&restored, &sub.id).await.unwrap();
    assert_eq!(restored_sub.status, "completed");
    assert_ne!(restored_sub.token, sub.token);
    let qr: (String, bool) = sqlx::query_as("SELECT token, active FROM public_links WHERE id = 'qr'").fetch_one(&restored).await.unwrap();
    assert_ne!(qr.0, "old-qr");
    assert!(!qr.1);
    restored.close().await;

    // restoring over existing data moves it aside
    let previous = crate::backup::restore(&archive, &fresh, None, false, true).await.unwrap().signing_previous.expect("previous data kept");
    assert!(previous.join("pdfsign.db").is_file());

    // a broken archive (garbage database, missing PDF) leaves the current data untouched
    let before = std::fs::read(fresh.join("pdfsign.db")).unwrap();
    let bad = e.root.join("bad.zip");
    {
        let mut zw = zip::ZipWriter::new(std::fs::File::create(&bad).unwrap());
        zw.start_file("pdfsign.db", zip::write::SimpleFileOptions::default()).unwrap();
        std::io::Write::write_all(&mut zw, b"not a database").unwrap();
        zw.finish().unwrap();
    }
    assert!(crate::backup::restore(&bad, &fresh, None, false, true).await.is_err());
    let no_pdf = e.root.join("no-pdf.zip");
    {
        let mut src = zip::ZipArchive::new(std::fs::File::open(&archive).unwrap()).unwrap();
        let mut zw = zip::ZipWriter::new(std::fs::File::create(&no_pdf).unwrap());
        let mut db = Vec::new();
        std::io::Read::read_to_end(&mut src.by_name("pdfsign.db").unwrap(), &mut db).unwrap();
        zw.start_file("pdfsign.db", zip::write::SimpleFileOptions::default()).unwrap();
        std::io::Write::write_all(&mut zw, &db).unwrap();
        zw.raw_copy_file(src.by_name("manifest.json").unwrap()).unwrap();
        zw.finish().unwrap();
    }
    let err = crate::backup::restore(&no_pdf, &fresh, None, false, true).await.err().unwrap();
    assert!(format!("{err:#}").contains("template PDF"), "{err:#}");
    // archives from earlier versions (format 1 or no manifest) are refused
    let old = e.root.join("old.zip");
    {
        let mut src = zip::ZipArchive::new(std::fs::File::open(&archive).unwrap()).unwrap();
        let mut zw = zip::ZipWriter::new(std::fs::File::create(&old).unwrap());
        for i in 0..src.len() {
            let entry = src.by_index(i).unwrap();
            if entry.name().unwrap() != "manifest.json" {
                zw.raw_copy_file(entry).unwrap();
            }
        }
        zw.start_file("manifest.json", zip::write::SimpleFileOptions::default()).unwrap();
        std::io::Write::write_all(&mut zw, br#"{"app": "pdfsign", "format": 1}"#).unwrap();
        zw.finish().unwrap();
    }
    let err = crate::backup::restore(&old, &fresh, None, false, true).await.err().unwrap();
    assert!(format!("{err:#}").contains("earlier pdfsign version"), "{err:#}");
    assert_eq!(std::fs::read(fresh.join("pdfsign.db")).unwrap(), before);
    assert!(fresh.join("templates").join(format!("{}.pdf", t.id)).is_file());
    assert!(!std::fs::read_dir(&fresh).unwrap().any(|d| d.unwrap().file_name().to_string_lossy().starts_with(".restore-")));
}

#[tokio::test]
async fn template_is_validated_as_a_whole() {
    let e = env().await;
    let st = &e.st;
    let t = template(st, 1).await;
    // dropping a section that still has fields is rejected even without sending fields
    let up = |v: serde_json::Value| serde_json::from_value::<TemplateUpdate>(v).unwrap();
    let r = update_template(st, &t.id, up(serde_json::json!({ "sections": [{ "id": 0, "name": "Recipient", "required": true }] }))).await;
    assert!(r.is_err());
    // geometry outside the page
    let mut f = t.fields.clone();
    f[1].y = 0.99;
    assert!(update_template(st, &t.id, up(serde_json::json!({ "fields": f }))).await.is_err());
    // a required section with only autofill fields can never be completed
    let mut f = t.fields.clone();
    f[0].autofill = Some("person_name".into());
    assert!(update_template(st, &t.id, up(serde_json::json!({ "fields": f }))).await.is_err());
    // signature fields cannot be autofilled
    let mut f = t.fields.clone();
    f[1].kind = FieldKind::Signature;
    f[1].autofill = Some("today".into());
    assert!(update_template(st, &t.id, up(serde_json::json!({ "fields": f }))).await.is_err());
    // renaming a valid template still works
    assert_eq!(update_template(st, &t.id, up(serde_json::json!({ "name": "Kit" }))).await.unwrap().name, "Kit");
}

#[tokio::test]
async fn duplicated_template_copies_layout_but_not_documents() {
    let e = env().await;
    let st = &e.st;
    let t = template(st, 2).await;
    let t = update_template(st, &t.id, serde_json::from_value(serde_json::json!({ "validity_days": 365, "description": "yearly", "category": "handout" })).unwrap())
        .await
        .unwrap();
    let p = create_person(&st.pool, "Gina Wolf", None, None).await.unwrap();
    find_or_create_submission(&st.pool, &t, &p, false, None).await.unwrap();

    let copy = duplicate_template(st, &t.id, Some("Equipment 2027")).await.unwrap();
    assert_ne!(copy.id, t.id);
    assert_eq!(copy.name, "Equipment 2027");
    assert_eq!(copy.slug, "equipment-2027");
    assert_eq!(copy.fields.len(), t.fields.len());
    assert_eq!(copy.sections.len(), t.sections.len());
    assert_eq!(copy.validity_days, Some(365));
    assert_eq!(copy.category, TemplateCategory::Handout);
    assert_eq!(copy.description, "yearly");
    assert_eq!(copy.source, None);
    assert_eq!(copy.pdf_sha256, t.pdf_sha256);
    assert!(st.template_pdf_path(&copy.id).is_file());
    let (n,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM submissions WHERE template_id = ?").bind(&copy.id).fetch_one(&st.pool).await.unwrap();
    assert_eq!(n, 0);
    // without a name the copy is called "<name> (copy)"
    assert_eq!(duplicate_template(st, &t.id, None).await.unwrap().name, format!("{} (copy)", t.name));
}

#[tokio::test]
async fn export_can_be_limited_to_one_template() {
    let e = env().await;
    let st = &e.st;
    let a = template(st, 0).await;
    let b = template(st, 0).await;
    for (t, name) in [(&a, "Hans Berg"), (&b, "Ida Busch"), (&b, "Jan Kurz")] {
        let p = create_person(&st.pool, name, None, None).await.unwrap();
        let (sub, _) = find_or_create_submission(&st.pool, t, &p, false, None).await.unwrap();
        let h = session(st, &sub).await;
        sign(st, &sub, t, &p, &h, &[("name", name)]).await.unwrap();
    }
    let all = export_all(st, &e.root.join("all"), None).await.unwrap();
    assert_eq!(all.written, 3);
    let one = export_all(st, &e.root.join("one"), Some(&b.slug)).await.unwrap();
    assert_eq!(one.written, 2);
    assert!(!e.root.join("one").join(&a.slug).exists());
    assert_eq!(std::fs::read_dir(e.root.join("one").join(&b.slug)).unwrap().count(), 2);
    assert!(export_all(st, &e.root.join("none"), Some("no-such-template")).await.is_err());
}

#[tokio::test]
async fn activity_log_filters_by_level_and_pages() {
    let e = env().await;
    let st = &e.st;
    crate::activity::info(&st.pool, "template", Some("alice"), "template 'A' saved").await;
    crate::activity::warn(&st.pool, "import", Some("alice"), "submission 7: image missing").await;
    crate::activity::error(&st.pool, "import", None, "submission 8: DocuSeal returned 500").await;
    let list = |v: serde_json::Value| {
        let f: crate::activity::Filter = serde_json::from_value(v).unwrap();
        let pool = st.pool.clone();
        async move { crate::activity::list(&pool, &f).await.unwrap() }
    };
    assert_eq!(list(serde_json::json!({})).await.len(), 3);
    assert_eq!(list(serde_json::json!({ "level": "warn" })).await.len(), 2);
    let errors = list(serde_json::json!({ "level": "error" })).await;
    assert_eq!(errors.len(), 1);
    assert!(errors[0].message.contains("500"));
    assert_eq!(list(serde_json::json!({ "category": "template" })).await.len(), 1);
    assert_eq!(list(serde_json::json!({ "q": "image" })).await.len(), 1);
    // newest first, `before` continues with older entries
    let first = list(serde_json::json!({ "limit": 2 })).await;
    assert_eq!(first.len(), 2);
    assert_eq!(first[0].level, "error");
    let rest = list(serde_json::json!({ "before": first[1].id })).await;
    assert_eq!(rest.len(), 1);
    assert_eq!(rest[0].level, "info");
}

#[tokio::test]
async fn export_jobs_report_progress_and_hand_out_the_zip_once() {
    use crate::export_job::{self, Kind, StartRequest};
    let e = env().await;
    let st = &e.st;
    let t = template(st, 0).await;
    for name in ["Kai Lang", "Lea Roth"] {
        let p = create_person(&st.pool, name, None, None).await.unwrap();
        let (sub, _) = find_or_create_submission(&st.pool, &t, &p, false, None).await.unwrap();
        let h = session(st, &sub).await;
        sign(st, &sub, &t, &p, &h, &[("name", name)]).await.unwrap();
    }
    let wait = |id: String| async move {
        for _ in 0..200 {
            let j = export_job::get(st, &id).unwrap();
            if !j.running {
                return j;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        panic!("export did not finish");
    };

    let zip = export_job::start(st, StartRequest { kind: Kind::Zip, dir: None, template: Some(t.slug.clone()) }, "tester").await.unwrap();
    let done = wait(zip.id.clone()).await;
    assert_eq!((done.done, done.total), (2, 2));
    assert_eq!(done.phase, "finished");
    assert!(done.ready);
    assert_eq!(done.report.as_ref().unwrap().written, 2);
    let (name, archive) = export_job::take_zip(st, &zip.id).unwrap();
    assert!(name.starts_with(&format!("signatures-{}-", t.slug)));
    assert!(zip::ZipArchive::new(std::fs::File::open(&archive.0).unwrap()).unwrap().len() >= 3);
    let path = archive.0.clone();
    drop((archive, done));
    assert!(!path.exists(), "the archive is deleted with its last handle");
    assert!(export_job::take_zip(st, &zip.id).is_err(), "a ZIP is handed out once");
    assert!(!export_job::get(st, &zip.id).unwrap().ready);

    let dir = e.root.join("disk");
    let disk = export_job::start(st, StartRequest { kind: Kind::Disk, dir: Some(dir.clone()), template: None }, "tester").await.unwrap();
    let done = wait(disk.id).await;
    assert_eq!(done.report.unwrap().written, 2);
    assert!(dir.join("index.csv").is_file());

    assert!(export_job::start(st, StartRequest { kind: Kind::Zip, dir: None, template: Some("missing".into()) }, "tester").await.is_err());
    let (logged,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM activity_log WHERE category = 'export'").fetch_one(&st.pool).await.unwrap();
    assert_eq!(logged, 2);
}

#[tokio::test]
async fn general_links_need_the_zip_and_never_reveal_the_personal_token() {
    let e = env().await;
    let st = &e.st;
    let t = template(st, 1).await;
    let alice = create_person(&st.pool, "Alice Example", None, Some("12345")).await.unwrap();
    // a pending personal link, as the bot would DM it
    let (personal, _) = find_or_create_submission(&st.pool, &t, &alice, false, None).await.unwrap();
    let bob = create_person(&st.pool, "Bob Nozip", None, None).await.unwrap();
    let (bobs, _) = find_or_create_submission(&st.pool, &t, &bob, false, None).await.unwrap();
    sqlx::query("INSERT INTO public_links (id, template_id, token, created_at) VALUES ('qr', ?, 'qr-link', ?)")
        .bind(&t.id).bind(now()).execute(&st.pool).await.unwrap();
    let (base, server) = http_app(st.clone()).await;
    let client = reqwest::Client::new();
    let identify = |body: serde_json::Value| client.post(format!("{base}/api/public/p/qr-link/identify")).json(&body).send();

    // without a ZIP code, registered and unknown names get the same answer
    for name in ["Alice Example", "Nobody Known"] {
        let r: serde_json::Value = identify(serde_json::json!({"name": name})).await.unwrap().json().await.unwrap();
        assert_eq!(r, serde_json::json!({"result": "need_zip", "reason": "verify"}));
    }
    // the right name with a wrong ZIP code does not reach Alice's document
    let r: serde_json::Value = identify(serde_json::json!({"name": "Alice Example", "zip": "99999"})).await.unwrap().json().await.unwrap();
    assert_eq!(r["result"], "sign");
    let reached: String = sqlx::query_scalar("SELECT submission_id FROM signer_sessions WHERE handle = ?")
        .bind(r["handle"].as_str().unwrap()).fetch_one(&st.pool).await.unwrap();
    assert_ne!(reached, personal.id);
    // a namesake without a ZIP code on file is no match: the signer gets a new entry they can
    // sign, not the namesake's document, and the next scan finds that entry again
    let identify_bob = || identify(serde_json::json!({"name": "Bob Nozip", "zip": "12345"}));
    let r: serde_json::Value = identify_bob().await.unwrap().error_for_status().unwrap().json().await.unwrap();
    assert_eq!(r["result"], "sign");
    let form: serde_json::Value = client.post(format!("{base}/api/public/s/{}/submit", r["handle"].as_str().unwrap()))
        .header("x-session", r["session"].as_str().unwrap()).json(&serde_json::json!({"values": {"name": "Bob Nozip"}, "pdf_sha256": t.pdf_sha256}))
        .send().await.unwrap().error_for_status().unwrap().json().await.unwrap();
    assert_eq!(form["status"], "completed");
    assert_eq!(get_submission(&st.pool, &bobs.id).await.unwrap().status, "pending");
    let r: serde_json::Value = identify_bob().await.unwrap().json().await.unwrap();
    assert_eq!(r["result"], "valid");
    let people = persons_by_name(&st.pool, "Bob Nozip").await.unwrap();
    assert_eq!(people.len(), 2);
    // merged into the namesake, the entry keeps its ZIP code and is still found
    let new = people.iter().find(|p| p.id != bob.id).unwrap();
    assert_eq!(merge_persons(&st.pool, &new.id, &bob.id).await.unwrap().zip.as_deref(), Some("12345"));
    let r: serde_json::Value = identify_bob().await.unwrap().json().await.unwrap();
    assert_eq!(r["result"], "valid");
    assert_eq!(persons_by_name(&st.pool, "Bob Nozip").await.unwrap().len(), 1);

    // name + ZIP: a session on a handle, never the personal token
    let r: serde_json::Value = identify(serde_json::json!({"name": "alice  example", "zip": "12 345"})).await.unwrap().json().await.unwrap();
    assert_eq!(r["result"], "sign");
    assert!(r.get("token").is_none());
    let handle = r["handle"].as_str().unwrap();
    assert!(handle.starts_with("qr-") && !r.to_string().contains(&personal.token));
    let session = r["session"].as_str().unwrap();
    let page = format!("{base}/api/public/s/{handle}");
    assert_eq!(client.get(&page).send().await.unwrap().status(), 200);
    // the handle is not a link: it cannot be unlocked by name
    assert_eq!(client.post(format!("{page}/unlock")).json(&serde_json::json!({"name": "Alice Example"})).send().await.unwrap().status(), 410);
    let form: serde_json::Value = client.post(format!("{page}/submit")).header("x-session", session)
        .json(&serde_json::json!({"values": {"name": "Alice Example"}, "pdf_sha256": t.pdf_sha256})).send().await.unwrap().error_for_status().unwrap().json().await.unwrap();
    assert_eq!(form["status"], "completed");
    assert_eq!(form["can_edit"], false);
    assert_eq!(get_submission(&st.pool, &personal.id).await.unwrap().status, "completed", "the open document was used");
    let identify_alice = || identify(serde_json::json!({"name": "Alice Example", "zip": "12345"}));
    let completed: serde_json::Value = identify_alice().await.unwrap().json().await.unwrap();
    assert_eq!(completed["result"], "valid");

    set_template_category(st, &t, TemplateCategory::Handout).await;
    let addition: serde_json::Value = identify_alice().await.unwrap().json().await.unwrap();
    assert_eq!(addition["result"], "sign");
    assert!(!addition.to_string().contains(&personal.token));
    let continued_page = format!("{base}/api/public/s/{}", addition["handle"].as_str().unwrap());
    let continued: serde_json::Value = client.post(format!("{continued_page}/submit"))
        .header("x-session", addition["session"].as_str().unwrap()).json(&serde_json::json!({"values": {"item1": "Helmet"}, "pdf_sha256": t.pdf_sha256}))
        .send().await.unwrap().error_for_status().unwrap().json().await.unwrap();
    assert_eq!(continued["values"]["item1"]["value"], "Helmet");
    assert_eq!(continued["can_edit"], false);
    assert_eq!(continued["can_continue"], true);
    assert_eq!(load_rounds(&st.pool, &personal.id).await.unwrap().len(), 2);
    // a full continuous document continues on a new one, from its own page and from the code
    let go_on = |session: &str| client.post(format!("{continued_page}/continue")).header("x-session", session).send();
    assert_eq!(go_on("wrong").await.unwrap().status(), 401);
    let next: serde_json::Value = go_on(addition["session"].as_str().unwrap()).await.unwrap().error_for_status().unwrap().json().await.unwrap();
    let full: serde_json::Value = identify_alice().await.unwrap().json().await.unwrap();
    assert_eq!(full["result"], "sign");
    let mut reached = Vec::new();
    for r in [&next, &full] {
        reached.push(sqlx::query_scalar::<_, String>("SELECT submission_id FROM signer_sessions WHERE handle = ?")
            .bind(r["handle"].as_str().unwrap()).fetch_one(&st.pool).await.unwrap());
    }
    assert_ne!(reached[0], personal.id);
    assert_eq!(reached[0], reached[1], "the open next document is reused");
    let next_doc = get_submission(&st.pool, &reached[0]).await.unwrap();
    assert_eq!(next_doc.status, "pending");
    assert!(!next.to_string().contains(&next_doc.token));
    assert!(validity(&t, &get_submission(&st.pool, &personal.id).await.unwrap()).valid, "the signed document stays valid");
    // a standard document is finished for good
    set_template_category(st, &t, TemplateCategory::Standard).await;
    assert_eq!(go_on(addition["session"].as_str().unwrap()).await.unwrap().status(), 409);
    // once the session ends, so does the handle
    sqlx::query("UPDATE signer_sessions SET expires_at = '2000-01-01'").execute(&st.pool).await.unwrap();
    assert_eq!(client.get(&page).send().await.unwrap().status(), 410);
    server.abort();
}

#[tokio::test]
async fn discord_registration_cannot_rename_a_person() {
    let e = env().await;
    let p = upsert_discord_person(&e.st.pool, "bot: test", "123456789", Some("Carla Example"), Some("carla"), Some("11111")).await.unwrap();
    assert_eq!(p.zip.as_deref(), Some("11111"));
    // the same name in another spelling is fine, the ZIP code on file stays
    let same = upsert_discord_person(&e.st.pool, "bot: test", "123456789", Some("carla  EXAMPLE"), None, Some("22222")).await.unwrap();
    assert_eq!((same.name.as_str(), same.zip.as_deref()), ("Carla Example", Some("11111")));
    let err = upsert_discord_person(&e.st.pool, "bot: test", "123456789", Some("Someone Else"), None, None).await.unwrap_err();
    assert_eq!(err.code, "already_registered");
    assert_eq!(get_person(&e.st.pool, &p.id).await.unwrap().name, "Carla Example");
    // a person renamed by staff (name and key together) is found under the new name only
    sqlx::query("UPDATE persons SET name = 'Carla Renamed', name_key = ? WHERE id = ?")
        .bind(crate::util::normalize_name("Carla Renamed")).bind(&p.id).execute(&e.st.pool).await.unwrap();
    assert_eq!(persons_by_name(&e.st.pool, "Carla Renamed").await.unwrap().len(), 1);
    assert!(persons_by_name(&e.st.pool, "Carla Example").await.unwrap().is_empty());
}

#[tokio::test]
async fn browsers_get_hardened_responses_and_cross_site_writes_are_refused() {
    let e = env().await;
    let st = &e.st;
    std::fs::create_dir_all(&st.cfg.web_dir).unwrap();
    std::fs::write(st.cfg.web_dir.join("index.html"), "<!doctype html>").unwrap();
    let staff = login_session(st, "staff").await;
    let (base, server) = http_app(st.clone()).await;
    let client = reqwest::Client::new();
    let page = client.get(format!("{base}/s/whatever")).send().await.unwrap();
    assert!(page.headers()["content-security-policy"].to_str().unwrap().contains("frame-ancestors"));
    assert_eq!(page.headers()["referrer-policy"], "no-referrer");
    assert_eq!(page.headers()["x-content-type-options"], "nosniff");

    let group = |site: Option<&str>, origin: Option<&str>| {
        let mut r = client.post(format!("{base}/api/admin/groups")).header("cookie", &staff).json(&serde_json::json!({"name": random_token(8)}));
        if let Some(site) = site { r = r.header("sec-fetch-site", site); }
        if let Some(origin) = origin { r = r.header("origin", origin); }
        r.send()
    };
    assert_eq!(group(Some("same-site"), None).await.unwrap().status(), 403);
    assert_eq!(group(None, Some("https://calendar.example.com")).await.unwrap().status(), 403);
    assert_eq!(group(Some("same-origin"), None).await.unwrap().status(), 200);
    assert_eq!(group(None, Some("http://localhost")).await.unwrap().status(), 200);
    assert_eq!(group(None, None).await.unwrap().status(), 200);
    server.abort();
}

#[tokio::test]
async fn internal_errors_are_not_shown_to_clients() {
    use axum::response::IntoResponse;
    let res = AppError::from(anyhow::anyhow!("/data/secret/path: permission denied")).into_response();
    assert_eq!(res.status(), 500);
    let detail = res.extensions().get::<crate::activity::FailedRequest>().map(|f| f.0.clone()).unwrap();
    assert!(detail.contains("/data/secret/path"), "the activity log keeps the detail");
    let body = axum::body::to_bytes(res.into_body(), 4096).await.unwrap();
    assert!(!String::from_utf8_lossy(&body).contains("secret"));
}

#[tokio::test]
async fn output_folders_cannot_be_published_or_live_data() {
    let e = env().await;
    let st = &e.st;
    for bad in [st.cfg.web_dir.join("exports"), st.cfg.data_dir.clone(), st.cfg.data_dir.join("templates"), PathBuf::from("relative")] {
        assert!(check_output_dir(st, &bad).is_err(), "{}", bad.display());
    }
    assert!(check_output_dir(st, &st.cfg.export_dir).is_ok());
    assert!(check_output_dir(st, &st.cfg.data_dir.join("backups")).is_ok());
    // the defaults for a relative DATA_DIR (`./data/export`, `./data/backups`) are usable
    for relative in ["./data/export", "./data/backups"] {
        let dir = crate::output_dir(PathBuf::from(relative)).unwrap();
        assert!(dir.is_absolute(), "{}", dir.display());
        assert!(check_output_dir(st, &dir).is_ok(), "{}", dir.display());
    }
}

#[test]
fn ipv6_clients_share_a_rate_limit_per_64() {
    use crate::state::rate_key;
    assert_eq!(rate_key("2001:db8:1:2:aaaa::1"), rate_key("2001:db8:1:2:bbbb::2"));
    assert_ne!(rate_key("2001:db8:1:2::1"), rate_key("2001:db8:1:3::1"));
    assert_eq!(rate_key("192.0.2.1"), "192.0.2.1");
}

#[tokio::test]
async fn signed_templates_preserve_existing_fields_and_sections() {
    use serde_json::json;
    let e = env().await;
    let st = &e.st;
    let t = template(st, 1).await;
    let p = create_person(&st.pool, "Anna Example", None, None).await.unwrap();
    let (sub, _) = find_or_create_submission(&st.pool, &t, &p, false, None).await.unwrap();
    let h = session(st, &sub).await;
    sign(st, &sub, &t, &p, &h, &[("name", "Anna")]).await.unwrap();
    // A revoked or partially signed record still protects the template.
    revoke_submission(&st.pool, &sub.id).await.unwrap();
    for (key, value) in [("page", json!(1)), ("x", json!(0.2)), ("y", json!(0.3)),
        ("w", json!(0.4)), ("h", json!(0.05)), ("type", json!("signature")),
        ("section", json!(1)), ("font_size", json!(20)), ("name", json!("Changed"))] {
        let mut fields = json!(t.fields);
        fields[0][key] = value;
        let err = update_template(st, &t.id, serde_json::from_value(json!({"fields": fields})).unwrap()).await.unwrap_err();
        assert_eq!(err.code, "template_signed", "{key}: {}", err.message);
    }
    let mut sections = t.sections.clone();
    sections[0].required = false;
    for change in [json!({"sections": sections}), json!({"fields": []}),
        json!({"sections": [t.sections[0]], "fields": [t.fields[0]]})] {
        assert_eq!(update_template(st, &t.id, serde_json::from_value(change).unwrap()).await.unwrap_err().code, "template_signed");
    }
    let mut fields = t.fields.clone();
    fields.push(text_field("new", 0, 0.6));
    assert_eq!(update_template(st, &t.id, serde_json::from_value(json!({"fields": fields})).unwrap()).await.unwrap_err().code, "template_signed");
    // New sections/fields and document settings remain editable.
    fields.last_mut().unwrap().section = 2;
    let mut sections = t.sections.clone();
    sections.push(Section { id: 2, name: "New row".into(), required: false });
    let changed = update_template(st, &t.id, serde_json::from_value(json!({
        "name": "Next year", "slug": "next-year", "description": "Updated", "validity_days": 365,
        "category": "handout", "archived": true, "fields": fields, "sections": sections,
    })).unwrap()).await.unwrap();
    assert_eq!(changed.fields.len(), 3);
    assert_eq!(changed.category, TemplateCategory::Handout);
    let copy = duplicate_template(st, &t.id, None).await.unwrap();
    let mut fields = copy.fields.clone();
    fields[0].x = 0.2;
    update_template(st, &copy.id, serde_json::from_value(json!({"fields": fields})).unwrap()).await.unwrap();
}

#[tokio::test]
async fn creation_and_validity_are_validated_without_overflow() {
    use serde_json::json;
    let e = env().await;
    let pdf = crate::pdf::tests::blank_pdf();
    let mut bad = text_field("bad", 0, 0.1);
    bad.page = 1;
    assert!(create_template(&e.st, "Bad", &pdf, vec![bad], vec![], None).await.is_err());
    assert_eq!(sqlx::query_scalar::<_, i64>("SELECT count(*) FROM templates").fetch_one(&e.st.pool).await.unwrap(), 0);
    assert_eq!(std::fs::read_dir(e.st.cfg.data_dir.join("templates")).unwrap().count(), 0);
    let t = template(&e.st, 0).await;
    for days in [i64::MIN, -1, 0, 36501, i64::MAX] {
        let err = update_template(&e.st, &t.id, serde_json::from_value(json!({"validity_days": days})).unwrap()).await.unwrap_err();
        assert_eq!(err.status, axum::http::StatusCode::BAD_REQUEST);
    }
    for days in [json!(1), json!(36500), json!(null)] {
        update_template(&e.st, &t.id, serde_json::from_value(json!({"validity_days": days})).unwrap()).await.unwrap();
    }
    let p = create_person(&e.st.pool, "Valid Person", None, None).await.unwrap();
    let (mut sub, _) = find_or_create_submission(&e.st.pool, &t, &p, false, None).await.unwrap();
    sub.status = "completed".into();
    sub.completed_at = Some(now());
    let mut corrupt = t.clone();
    for days in [i64::MIN, i64::MAX] {
        corrupt.validity_days = Some(days);
        assert!(!validity(&corrupt, &sub).valid);
    }
    sqlx::query("UPDATE templates SET validity_days = ? WHERE id = ?").bind(i64::MAX).bind(&t.id).execute(&e.st.pool).await.unwrap();
    assert!(duplicate_template(&e.st, &t.id, None).await.is_err());
}

#[tokio::test]
async fn concurrent_qr_identification_creates_one_person() {
    let e = env().await;
    let mut requests = Vec::new();
    let creates = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    for _ in 0..16 {
        let pool = e.st.pool.clone();
        let creates = creates.clone();
        requests.push(tokio::spawn(async move {
            match identify_or_create_person(&pool, "Anna Example", Some("12 345"), || {
                creates.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                Ok(())
            }).await.unwrap() {
                Identified::Person(p) => p.id,
                _ => panic!("expected a person"),
            }
        }));
    }
    let mut ids = std::collections::BTreeSet::new();
    for request in requests { ids.insert(request.await.unwrap()); }
    assert_eq!(ids.len(), 1);
    assert_eq!(creates.load(std::sync::atomic::Ordering::Relaxed), 1);
    assert_eq!(sqlx::query_scalar::<_, i64>("SELECT count(*) FROM persons").fetch_one(&e.st.pool).await.unwrap(), 1);
}

#[tokio::test]
async fn api_responses_are_never_cached_even_for_errors_or_missing_sessions() {
    let e = env().await;
    let staff = login_session(&e.st, "staff").await;
    let (base, server) = http_app(e.st.clone()).await;
    let client = reqwest::Client::new();
    for path in ["/api/admin/me", "/api/public/s/invalid", "/api/v1/templates", "/api/does-not-exist"] {
        for auth in [false, true] {
            let mut request = client.get(format!("{base}{path}"));
            if auth { request = request.header("cookie", &staff).header("X-Session", "a-session"); }
            let response = request.send().await.unwrap();
            assert_eq!(response.headers().get("cache-control").unwrap(), "no-store", "{path}");
            assert!(response.headers().get_all("vary").iter().any(|v| v.to_str().unwrap().split(',').any(|v| v.trim().eq_ignore_ascii_case("x-session"))));
        }
    }
    server.abort();
}

#[test]
fn filenames_are_single_components_on_all_platforms() {
    for bad in ["", ".", "..", "/tmp/evil/", "../evil.pdf", "a/b", "a\\b", "C:evil", "a\0b", "a\nb"] {
        assert!(filename_component(bad).is_err(), "{bad:?}");
    }
    for good in ["2026-12-10_Anna_123.pdf", "äöü.pdf", "form-2026"] {
        assert_eq!(filename_component(good).unwrap(), good);
    }
}

#[tokio::test]
async fn corrupted_export_dates_and_slugs_cannot_escape_the_export_root() {
    let e = env().await;
    let t = template(&e.st, 0).await;
    let p = create_person(&e.st.pool, "Anna Example", None, None).await.unwrap();
    let (sub, _) = find_or_create_submission(&e.st.pool, &t, &p, false, None).await.unwrap();
    let h = session(&e.st, &sub).await;
    sign(&e.st, &sub, &t, &p, &h, &[("name", "Anna")]).await.unwrap();
    for date in ["/tmp/evil/", "🥨🥨🥨🥨"] {
        sqlx::query("UPDATE submissions SET completed_at = ? WHERE id = ?").bind(date).bind(&sub.id).execute(&e.st.pool).await.unwrap();
        let report = export_all(&e.st, &e.root.join("export"), None).await.unwrap();
        assert_eq!(report.written, 0);
        assert_eq!(report.failed.len(), 1);
    }
    sqlx::query("UPDATE submissions SET completed_at = ? WHERE id = ?").bind(now()).bind(&sub.id).execute(&e.st.pool).await.unwrap();
    sqlx::query("UPDATE templates SET slug = '../escaped' WHERE id = ?").bind(&t.id).execute(&e.st.pool).await.unwrap();
    assert!(export_all(&e.st, &e.root.join("export"), None).await.is_err());
    assert!(!e.root.join("escaped").exists());
}

#[tokio::test]
async fn zip_exports_use_private_archives_and_clean_up_staging() {
    let e = env().await;
    let (archive, report) = export_zip_with(&e.st, None, &|_, _| {}).await.unwrap();
    assert_eq!(report.written, 0);
    #[cfg(unix)] {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&archive.0).unwrap().permissions().mode() & 0o777, 0o600);
    }
    let path = archive.0.clone();
    assert!(!path.with_extension("").exists());
    drop(archive);
    assert!(!path.exists());
}

#[tokio::test]
async fn restore_rejects_excess_entries_and_oversized_pdf_metadata_before_installing() {
    use std::io::Write;
    let e = env().await;
    let current = e.st.cfg.data_dir.join("pdfsign.db");
    let before = std::fs::read(&current).unwrap();
    let many = e.root.join("too-many.zip");
    {
        let mut zip = zip::ZipWriter::new(std::fs::File::create(&many).unwrap());
        for n in 0..=crate::backup::RESTORE_MAX_ENTRIES {
            zip.start_file(format!("ignored-{n}"), zip::write::SimpleFileOptions::default()).unwrap();
        }
        zip.finish().unwrap();
    }
    let err = crate::backup::restore(&many, &e.st.cfg.data_dir, None, false, true).await.err().unwrap();
    assert!(err.to_string().contains("too many entries"), "{err:#}");
    let oversized = e.root.join("oversized.zip");
    let pdf_name = format!("templates/{}.pdf", new_id());
    {
        let mut zip = zip::ZipWriter::new(std::fs::File::create(&oversized).unwrap());
        for (name, data) in [("pdfsign.db", &b"fake db"[..]), ("manifest.json", &br#"{"format": 2}"#[..]), (&pdf_name, &b"x"[..])] {
            zip.start_file(name, zip::write::SimpleFileOptions::default()).unwrap();
            zip.write_all(data).unwrap();
        }
        zip.finish().unwrap();
    }
    let mut bytes = std::fs::read(&oversized).unwrap();
    for i in 0..bytes.len() - 46 - pdf_name.len() {
        if &bytes[i..i+4] == b"PK\x01\x02" && &bytes[i+46..i+46+pdf_name.len()] == pdf_name.as_bytes() {
            bytes[i+24..i+28].copy_from_slice(&((crate::backup::RESTORE_PDF_MAX_BYTES + 1) as u32).to_le_bytes());
            break;
        }
    }
    std::fs::write(&oversized, bytes).unwrap();
    let err = crate::backup::restore(&oversized, &e.st.cfg.data_dir, None, false, true).await.err().unwrap();
    assert!(format!("{err:#}").contains("size limit"), "{err:#}");
    assert_eq!(std::fs::read(current).unwrap(), before);
}

#[tokio::test]
async fn stored_templates_above_new_pdf_limits_still_render_and_export() {
    let e = env().await;
    let t = template(&e.st, 0).await;
    let p = create_person(&e.st.pool, "Historical Signer", None, None).await.unwrap();
    let (sub, _) = find_or_create_submission(&e.st.pool, &t, &p, false, None).await.unwrap();
    let h = session(&e.st, &sub).await;
    let sub = sign(&e.st, &sub, &t, &p, &h, &[("name", "Historical")]).await.unwrap();
    // Fixture representing a template accepted before upload/page policy was tightened.
    let bytes = crate::pdf::tests::many_page_pdf(crate::pdf::MAX_PDF_PAGES + 1);
    assert!(crate::pdf::page_count(&bytes).is_err());
    std::fs::write(e.st.template_pdf_path(&t.id), &bytes).unwrap();
    sqlx::query("UPDATE templates SET page_count = ?, pdf_sha256 = ? WHERE id = ?")
        .bind((crate::pdf::MAX_PDF_PAGES + 1) as i64).bind(sha256_hex(&bytes)).bind(&t.id).execute(&e.st.pool).await.unwrap();
    let (_, rendered) = render_submission(&e.st, &sub).await.unwrap();
    assert_eq!(crate::pdf::load(&rendered).unwrap().get_pages().len(), crate::pdf::MAX_PDF_PAGES + 2);
    let report = export_all(&e.st, &e.root.join("historical-export"), None).await.unwrap();
    assert_eq!(report.written, 1);
    assert!(report.failed.is_empty());
    assert_eq!(get_submission(&e.st.pool, &sub.id).await.unwrap().status, sub.status);
}

#[tokio::test]
async fn section_completion_metadata_omits_signature_blobs() {
    use base64::Engine;
    let e = env().await;
    let signature = Field { kind: FieldKind::Signature, ..text_field("signature", 0, 0.1) };
    let t = create_template(&e.st, "Signature", &crate::pdf::tests::blank_pdf(), vec![signature], vec![], None).await.unwrap();
    let p = create_person(&e.st.pool, "Signature Signer", None, None).await.unwrap();
    let (sub, _) = find_or_create_submission(&e.st.pool, &t, &p, false, None).await.unwrap();
    let mut png = Vec::new();
    image::RgbaImage::from_pixel(20, 10, image::Rgba([0, 0, 0, 255]))
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).unwrap();
    let data = format!("data:image/png;base64,{}", base64::engine::general_purpose::STANDARD.encode(png));
    let h = session(&e.st, &sub).await;
    sign(&e.st, &sub, &t, &p, &h, &[("signature", &data)]).await.unwrap();
    let values = load_values(&e.st.pool, &sub.id).await.unwrap();
    let metadata = load_value_metadata(&e.st.pool, &sub.id).await.unwrap();
    let rounds = load_rounds(&e.st.pool, &sub.id).await.unwrap();
    assert!(values[0].image.is_some());
    assert!(metadata.iter().all(|v| v.image.is_none() && v.value.is_empty()));
    assert_eq!(done_sections(&t, &values, &rounds), done_sections(&t, &metadata, &rounds));
}

#[tokio::test]
async fn a_template_pdf_can_be_replaced_until_a_document_is_signed() {
    use serde_json::json;
    let e = env().await;
    let st = &e.st;
    let two_pages = crate::pdf::tests::many_page_pdf(2);
    let one_page = crate::pdf::tests::blank_pdf();
    let mut second = text_field("second", 0, 0.3);
    second.page = 1;
    let t = create_template(st, "Waiver", &two_pages, vec![text_field("name", 0, 0.1), second], vec![], Some("docuseal:1".into())).await.unwrap();
    let cookie = login_session(st, "staff").await;
    let (base, server) = http_app(st.clone()).await;
    let client = reqwest::Client::new();
    let url = format!("{base}/api/admin/templates/{}/pdf", t.id);
    let put = |bytes: &[u8]| {
        let mut body = b"--x\r\ncontent-disposition: form-data; name=\"file\"; filename=\"new.pdf\"\r\n\r\n".to_vec();
        body.extend_from_slice(bytes);
        body.extend_from_slice(b"\r\n--x--\r\n");
        client.put(&url).header("cookie", &cookie).header("content-type", "multipart/form-data; boundary=x").body(body)
    };
    let error = |body: serde_json::Value| body["error"].as_str().unwrap().to_string();

    // the raw PDF comes back unchanged; a refused replacement leaves it alone
    for (bytes, reason) in [(&one_page[..], "'second' is on page 2"), (b"not a pdf", "PDF")] {
        let res = put(bytes).send().await.unwrap();
        assert_eq!(res.status(), 400);
        let message = error(res.json().await.unwrap());
        assert!(message.contains(reason), "{message}");
    }
    let running = st.backup_running.lock().await;
    assert_eq!(put(&two_pages).send().await.unwrap().status(), 409);
    drop(running);
    assert_eq!(client.get(&url).header("cookie", &cookie).send().await.unwrap().bytes().await.unwrap(), two_pages);
    let t = update_template(st, &t.id, serde_json::from_value(json!({"validity_days": null, "fields": [t.fields[0]]})).unwrap()).await.unwrap();

    // a signer who has the old PDF open must look at the new one before signing
    let p = create_person(&st.pool, "Anna Example", None, None).await.unwrap();
    let (sub, _) = find_or_create_submission(&st.pool, &t, &p, false, None).await.unwrap();
    let h = session(st, &sub).await;
    st.template_document(&t.id, &t.pdf_sha256).await.unwrap();
    let res = put(&one_page).send().await.unwrap();
    assert_eq!(res.status(), 200);
    let new: serde_json::Value = res.json().await.unwrap();
    assert_eq!((new["page_count"].as_i64(), new["source"].as_str()), (Some(1), None));
    assert_eq!(new["pdf_sha256"], sha256_hex(&one_page));
    assert_eq!(new["fields"], json!(t.fields));
    assert_eq!(std::fs::read(st.template_pdf_path(&t.id)).unwrap(), one_page);
    assert_eq!(sign(st, &sub, &t, &p, &h, &[("name", "Anna")]).await.unwrap_err().code, "template_changed");
    let unlocked: serde_json::Value = client.post(format!("{base}/api/public/s/{}/unlock", sub.token))
        .json(&json!({"name": "Anna Example"})).send().await.unwrap().json().await.unwrap();
    assert_eq!(unlocked["form"]["template"]["pdf_sha256"], new["pdf_sha256"]);
    let send = |path: &str, sha: &serde_json::Value| client.post(format!("{base}/api/public/s/{}/{path}", sub.token))
        .header("x-session", unlocked["session"].as_str().unwrap()).json(&json!({"values": {"name": "Anna"}, "pdf_sha256": sha}));
    for path in ["preview.pdf", "submit"] {
        assert_eq!(send(path, &json!(t.pdf_sha256)).send().await.unwrap().status(), 409, "{path}");
        assert_eq!(send(path, &json!(null)).send().await.unwrap().status(), 422, "{path} needs the hash of the PDF shown");
    }
    let preview = send("preview.pdf", &new["pdf_sha256"]).send().await.unwrap().bytes().await.unwrap();
    assert_eq!(crate::pdf::page_count(&preview).unwrap(), 1);
    assert_eq!(send("submit", &new["pdf_sha256"]).send().await.unwrap().status(), 200);

    // from now on the signed document needs this PDF; a copy can get a new one
    let res = put(&two_pages).send().await.unwrap();
    assert_eq!(res.status(), 409);
    assert_eq!(res.json::<serde_json::Value>().await.unwrap()["code"], "template_signed");
    assert_eq!(std::fs::read(st.template_pdf_path(&t.id)).unwrap(), one_page);
    let copy = duplicate_template(st, &t.id, None).await.unwrap();
    assert_eq!(replace_template_pdf(st, &copy.id, two_pages.clone()).await.unwrap().page_count, 2);
    assert_eq!(crate::backup::run_backup(st, "test").await.unwrap().last_ok, Some(true));
    server.abort();
}

async fn log_messages(st: &AppState) -> Vec<String> {
    sqlx::query_scalar("SELECT message FROM activity_log ORDER BY id").fetch_all(&st.pool).await.unwrap()
}

/// Sends the head of a request and one byte of its body, then nothing more.
async fn stalled_request(base: &str, head: &str) -> tokio::net::TcpStream {
    use tokio::io::AsyncWriteExt;
    let mut socket = tokio::net::TcpStream::connect(base.strip_prefix("http://").unwrap()).await.unwrap();
    socket.write_all(format!("{head} HTTP/1.1\r\nhost: x\r\ncontent-type: application/json\r\ncontent-length: 100\r\n\r\n{{").as_bytes()).await.unwrap();
    socket
}

#[tokio::test]
async fn slow_or_anonymous_requests_cannot_block_writes() {
    let e = env().await;
    let st = &e.st;
    let admin = login_session(st, "admin").await;
    let (base, server) = http_app(st.clone()).await;
    let client = reqwest::Client::builder().timeout(std::time::Duration::from_secs(5)).build().unwrap();
    let _stalled = [
        stalled_request(&base, "POST /api/public/s/AAAA/unlock").await,
        stalled_request(&base, "POST /api/admin/groups").await,
    ];
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    let reset = |cookie: &str| client.delete(format!("{base}/api/admin/data")).header("cookie", cookie.to_owned())
        .json(&serde_json::json!({"confirmation": "DELETE ALL DATA"})).send();
    // nobody but an admin gets as far as the lock, and nothing waits for the stalled requests
    assert_eq!(reset("").await.unwrap().status(), 401);
    let staff = login_session(st, "staff").await;
    assert_eq!(reset(&staff).await.unwrap().status(), 403);
    let unlock = client.post(format!("{base}/api/public/s/unknown/unlock")).json(&serde_json::json!({"name": "A"})).send().await.unwrap();
    assert_eq!(unlock.status(), 404);
    // a request is refused by size before it reaches a handler
    let large = client.post(format!("{base}/api/public/s/unknown/unlock")).body(vec![b' '; 300 * 1024]).send().await.unwrap();
    assert_eq!(large.status(), 413);
    // while a backup holds the lock, writes wait and reads do not
    let paused = st.gate.write().await;
    let write = tokio::spawn(client.post(format!("{base}/api/admin/groups")).header("cookie", &admin).json(&serde_json::json!({"name": "Crew"})).send());
    assert_eq!(client.get(format!("{base}/api/admin/groups")).header("cookie", &admin).send().await.unwrap().text().await.unwrap(), "[]");
    assert!(!write.is_finished());
    drop(paused);
    assert_eq!(write.await.unwrap().unwrap().status(), 200);
    assert_eq!(reset(&admin).await.unwrap().status(), 200);
    server.abort();
}

#[tokio::test]
async fn people_are_only_joined_by_an_explicit_merge_that_keeps_their_details() {
    let e = env().await;
    let st = &e.st;
    let cookie = login_session(st, "staff").await;
    let (base, server) = http_app(st.clone()).await;
    let client = reqwest::Client::new();
    let post = |path: String, body: serde_json::Value| client.post(format!("{base}/api/admin/{path}")).header("cookie", &cookie).json(&body).send();
    let a = create_person(&st.pool, "Anna Example", None, None).await.unwrap();
    let b = upsert_discord_person(&st.pool, "bot: test", "123456789", Some("Anna Example"), None, Some("12345")).await.unwrap();
    sqlx::query("UPDATE persons SET notes = 'from A' WHERE id = ?").bind(&a.id).execute(&st.pool).await.unwrap();
    sqlx::query("UPDATE persons SET notes = 'from B', email = 'b@example.com' WHERE id = ?").bind(&b.id).execute(&st.pool).await.unwrap();

    let res = post(format!("persons/{}/discord", a.id), serde_json::json!({"discord_id": " 123456789 "})).await.unwrap();
    assert_eq!(res.status(), 409);
    assert_eq!(person_by_discord(&st.pool, "123456789").await.unwrap().unwrap().id, b.id);
    // nothing is left of a person whose Discord account is already taken
    let res = post("persons".into(), serde_json::json!({"name": "New Person", "discord_id": "123456789"})).await.unwrap();
    assert_eq!(res.status(), 409);
    assert!(persons_by_name(&st.pool, "New Person").await.unwrap().is_empty());

    let merged: serde_json::Value = post("persons/merge".into(), serde_json::json!({"from": b.id, "into": a.id})).await.unwrap()
        .error_for_status().unwrap().json().await.unwrap();
    assert_eq!((merged["email"].as_str(), merged["zip"].as_str(), merged["notes"].as_str()), (Some("b@example.com"), Some("12345"), Some("from A\nfrom B")));
    assert_eq!(person_by_discord(&st.pool, "123456789").await.unwrap().unwrap().id, a.id);
    // unknown records are "not found", not a server error
    let group: serde_json::Value = post("groups".into(), serde_json::json!({"name": "Crew"})).await.unwrap().json().await.unwrap();
    let member = |id: &str| client.put(format!("{base}/api/admin/groups/{}/members/{id}", group["id"].as_str().unwrap())).header("cookie", &cookie).send();
    assert_eq!(member("nobody").await.unwrap().status(), 404);
    assert_eq!(member(&a.id).await.unwrap().status(), 200);
    server.abort();
}

#[tokio::test]
async fn changes_by_staff_are_in_the_activity_log_without_personal_details() {
    use reqwest::Method;
    use serde_json::json;
    let e = env().await;
    let st = &e.st;
    let cookie = login_session(st, "staff").await;
    let (base, server) = http_app(st.clone()).await;
    let client = reqwest::Client::new();
    let send = async |method: Method, path: String, body: serde_json::Value| -> serde_json::Value {
        client.request(method, format!("{base}/api/admin/{path}")).header("cookie", &cookie).json(&body)
            .send().await.unwrap().error_for_status().unwrap().json().await.unwrap()
    };
    let t = template(st, 0).await;
    let p = create_person(&st.pool, "Anna Example", None, None).await.unwrap();
    let (sub, _) = find_or_create_submission(&st.pool, &t, &p, true, None).await.unwrap();
    send(Method::PUT, format!("persons/{}", p.id), json!({"name": "Anna Renamed", "zip": "54321", "email": "anna@example.com"})).await;
    send(Method::PUT, format!("persons/{}", p.id), json!({"name": "Anna Renamed", "zip": "54321", "email": "anna@example.com"})).await;
    send(Method::POST, format!("persons/{}/discord", p.id), json!({"discord_id": "123456789"})).await;
    send(Method::DELETE, "discord/123456789".into(), json!(null)).await;
    send(Method::POST, format!("submissions/{}/reset-lock", sub.id), json!(null)).await;
    let link = send(Method::POST, format!("templates/{}/links", t.id), json!({"label": "Front desk"})).await;
    let id = link["id"].as_str().unwrap();
    send(Method::PUT, format!("links/{id}"), json!({"active": false})).await;
    send(Method::DELETE, format!("links/{id}"), json!(null)).await;
    let group = send(Method::POST, "groups".into(), json!({"name": "Crew"})).await;
    let group = group["id"].as_str().unwrap();
    for method in [Method::PUT, Method::DELETE] {
        send(method.clone(), format!("groups/{group}/members/{}", p.id), json!(null)).await;
        send(method, format!("groups/{group}/requirements/{}", t.id), json!(null)).await;
    }
    let log = log_messages(st).await;
    assert_eq!(log, [
        "person Anna Renamed: renamed from Anna Example, zip code changed, e-mail changed",
        "Discord account 123456789 linked to Anna Renamed",
        "Discord account 123456789 unlinked from Anna Renamed",
        "signing link unlocked for 'Equipment' of Anna Renamed",
        "general link 'Front desk' for 'Equipment' created",
        "general link 'Front desk' for 'Equipment' disabled",
        "general link 'Front desk' for 'Equipment' deleted",
        "group 'Crew' created",
        "group 'Crew': Anna Renamed added",
        "group 'Crew': Equipment is now required",
        "group 'Crew': Anna Renamed removed",
        "group 'Crew': Equipment is no longer required",
    ]);
    server.abort();
}

#[tokio::test]
async fn unknown_addresses_are_not_found() {
    let e = env().await;
    let web = &e.st.cfg.web_dir;
    std::fs::create_dir_all(web.join("assets")).unwrap();
    std::fs::write(web.join("index.html"), "<!doctype html>").unwrap();
    std::fs::write(web.join("assets/app-1.js"), "1").unwrap();
    let (base, server) = http_app(e.st.clone()).await;
    let client = reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).build().unwrap();
    for (path, status, kind) in [
        ("/s/token", 200, "text/html"), ("/p/token", 200, "text/html"), ("/assets/app-1.js", 200, "text/javascript"),
        ("/api/nope", 404, "application/json"), ("/api", 404, "application/json"), ("/api/admin/nope", 404, "application/json"),
        ("/api/public/nope", 404, "application/json"), ("/assets/gone-2.js", 404, ""), ("/nope", 404, "text/html"),
    ] {
        let res = client.get(format!("{base}{path}")).send().await.unwrap();
        assert_eq!(res.status(), status, "{path}");
        let content_type = res.headers().get("content-type").map_or("", |v| v.to_str().unwrap()).to_owned();
        assert!(content_type.starts_with(kind) && content_type.is_empty() == kind.is_empty(), "{path}: {content_type}");
        if kind == "text/html" { assert_eq!(res.headers()["cache-control"], "no-cache", "{path}"); }
    }
    assert_eq!(client.post(format!("{base}/api/nope")).send().await.unwrap().status(), 404);
    for path in ["/", "/admin", "/admin/", "/admin/people"] {
        assert_eq!(client.get(format!("{base}{path}")).send().await.unwrap().status(), 303, "{path} leads to the login");
    }
    server.abort();
}

#[tokio::test]
async fn api_tokens_can_be_limited_and_expire() {
    let e = env().await;
    let st = &e.st;
    let t = template(st, 0).await;
    let p = upsert_discord_person(&st.pool, "bot: test", "123456789", Some("Anna Example"), None, Some("12345")).await.unwrap();
    let (sub, _) = find_or_create_submission(&st.pool, &t, &p, false, None).await.unwrap();
    let (_, full) = crate::auth::create_api_key(st, "bot", ApiAccess::Full, None, None).await.unwrap();
    let (id, limited) = crate::auth::create_api_key(st, "door", ApiAccess::Status, Some(30), None).await.unwrap();
    assert!(crate::auth::create_api_key(st, "never", ApiAccess::Full, Some(0), None).await.is_err());
    let (base, server) = http_app(st.clone()).await;
    let client = reqwest::Client::new();
    let get = |key: &str, path: &str| client.get(format!("{base}/api/v1/{path}")).bearer_auth(key).send();
    let status = format!("persons/123456789/status?template={}", t.slug);
    let secret = [sub.token.as_str(), "12345"];
    let body = get(&full, &status).await.unwrap().error_for_status().unwrap().text().await.unwrap();
    assert!(body.contains(secret[0]));
    let body = get(&limited, &status).await.unwrap().error_for_status().unwrap().text().await.unwrap();
    assert!(body.contains("\"pending\"") && !secret.iter().any(|s| body.contains(s)), "{body}");
    assert_eq!(get(&limited, "templates").await.unwrap().status(), 200);
    for path in ["persons/123456789".to_owned(), format!("submissions/{}", sub.id), format!("submissions/{}/pdf", sub.id)] {
        assert_eq!(get(&limited, &path).await.unwrap().status(), 403, "{path}");
        assert_eq!(get(&full, &path).await.unwrap().status(), 200, "{path}");
    }
    let link = client.post(format!("{base}/api/v1/links")).bearer_auth(&limited)
        .json(&serde_json::json!({"template": t.slug, "discord_id": "123456789"})).send().await.unwrap();
    assert_eq!(link.status(), 403);
    sqlx::query("UPDATE api_keys SET expires_at = '2020-01-01T00:00:00Z' WHERE id = ?").bind(id).execute(&st.pool).await.unwrap();
    assert_eq!(get(&limited, &status).await.unwrap().status(), 401);
    server.abort();
}

#[tokio::test]
async fn failed_template_creation_leaves_no_file() {
    let e = env().await;
    sqlx::raw_sql("CREATE TRIGGER refuse BEFORE INSERT ON templates BEGIN SELECT RAISE(ABORT, 'no'); END").execute(&e.st.pool).await.unwrap();
    assert!(create_template(&e.st, "Waiver", &crate::pdf::tests::blank_pdf(), vec![], vec![], None).await.is_err());
    assert_eq!(std::fs::read_dir(e.st.cfg.data_dir.join("templates")).unwrap().count(), 0);
}

#[tokio::test]
async fn people_can_be_paged_in_every_order() {
    let e = env().await;
    let st = &e.st;
    let t = template(st, 0).await;
    // name, Discord username, documents
    for (i, (name, discord, documents)) in [
        ("Zoe Ast", Some("anton"), 0), ("Ärne Bo", None, 2), ("Bert Cy", Some("Zeppelin"), 1), ("arne bo", Some("berta"), 1), ("Dora Ek", None, 0),
    ].into_iter().enumerate() {
        let p = match discord {
            Some(d) => upsert_discord_person(&st.pool, "bot: test", &format!("10000{i}"), Some(name), Some(d), None).await.unwrap(),
            None => create_person(&st.pool, name, None, None).await.unwrap(),
        };
        for _ in 0..documents { find_or_create_submission(&st.pool, &t, &p, true, None).await.unwrap(); }
    }
    let cookie = login_session(st, "staff").await;
    let (base, server) = http_app(st.clone()).await;
    let client = reqwest::Client::new();
    for (query, expected) in [
        ("sort=name", ["Ärne Bo|arne bo", "arne bo|Ärne Bo", "Bert Cy", "Dora Ek", "Zoe Ast"]),
        ("sort=name&desc=true", ["Zoe Ast", "Dora Ek", "Bert Cy", "Ärne Bo|arne bo", "arne bo|Ärne Bo"]),
        ("sort=discord", ["Zoe Ast", "arne bo", "Bert Cy", "Ärne Bo|Dora Ek", "Dora Ek|Ärne Bo"]),
        ("sort=discord&desc=true", ["Bert Cy", "arne bo", "Zoe Ast", "Ärne Bo|Dora Ek", "Dora Ek|Ärne Bo"]),
        ("sort=documents", ["Dora Ek", "Zoe Ast", "arne bo", "Bert Cy", "Ärne Bo"]),
        ("sort=documents&desc=true", ["Ärne Bo", "arne bo", "Bert Cy", "Dora Ek", "Zoe Ast"]),
    ] {
        let mut names = Vec::new();
        let mut cursor: Vec<(&str, String)> = vec![];
        loop {
            let page: Vec<serde_json::Value> = client.get(format!("{base}/api/admin/persons?limit=2&{query}")).query(&cursor).header("cookie", &cookie)
                .send().await.unwrap().error_for_status().unwrap().json().await.unwrap();
            for p in &page {
                let name = p["name"].as_str().unwrap().to_owned();
                assert_eq!(p["same_name"], name.ends_with("ne bo") || name.ends_with("ne Bo"), "{name}");
                names.push(name);
            }
            let Some(last) = page.last() else { break };
            cursor = vec![("after_key", last["sort_key"].as_str().unwrap().into()), ("after_id", last["id"].as_str().unwrap().into())];
        }
        assert_eq!(names.len(), 5, "{query}: {names:?}");
        for (name, allowed) in names.iter().zip(expected) {
            assert!(allowed.split('|').any(|a| a == name), "{query}: {names:?}");
        }
    }
    server.abort();
}

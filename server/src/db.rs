//! Database schema and upgrades. `schema.sql` is the complete current schema and creates new
//! databases. An existing one is upgraded by the steps in [`migrate`], each of which runs once:
//! `PRAGMA user_version` counts the steps a database has seen.
//!
//! To change the schema, edit `schema.sql`, add a step that brings an existing database to
//! the same shape, and raise [`VERSION`].

use anyhow::{Context, Result};
use sqlx::{Connection, SqliteConnection};

use crate::models::{rename_docuseal_parties, Section};

const VERSION: i64 = 1;

/// Creates or upgrades the database behind `conn`, all or nothing.
pub async fn migrate(conn: &mut SqliteConnection) -> Result<()> {
    let mut tx = conn.begin_with("BEGIN IMMEDIATE").await?;
    let version: i64 = sqlx::query_scalar("PRAGMA user_version").fetch_one(&mut *tx).await?;
    if version == VERSION {
        return Ok(());
    }
    anyhow::ensure!(version < VERSION, "this database was used by a newer pdfsign (schema {version}, this version knows {VERSION})");
    let new: bool = sqlx::query_scalar("SELECT NOT EXISTS(SELECT 1 FROM sqlite_schema WHERE name = 'templates')").fetch_one(&mut *tx).await?;
    sqlx::raw_sql(include_str!("schema.sql")).execute(&mut *tx).await.context("creating the database schema")?;
    if !new && version < 1 {
        numbered_schema(&mut tx).await.context("upgrading a database from 0.1.2 or earlier")?;
    }
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!("PRAGMA user_version = {VERSION}"))).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(())
}

/// Step 1. Databases from 0.0.4 to 0.1.2 carry no version, so this step looks at what is there.
async fn numbered_schema(conn: &mut SqliteConnection) -> Result<()> {
    let has_category: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM pragma_table_info('templates') WHERE name = 'category')")
        .fetch_one(&mut *conn).await?;
    if !has_category {
        sqlx::raw_sql("ALTER TABLE templates ADD COLUMN category TEXT NOT NULL DEFAULT 'standard' CHECK (category IN ('standard', 'handout'))")
            .execute(&mut *conn).await?;
    }
    let has_access: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM pragma_table_info('api_keys') WHERE name = 'access')")
        .fetch_one(&mut *conn).await?;
    if !has_access {
        // existing keys keep what they can do today
        sqlx::raw_sql("ALTER TABLE api_keys ADD COLUMN access TEXT NOT NULL DEFAULT 'full' CHECK (access IN ('full', 'status'));
                       ALTER TABLE api_keys ADD COLUMN expires_at TEXT;")
            .execute(&mut *conn).await?;
    }
    // calendar connection problems belong on the Status page, without the feed token
    sqlx::query(
        "UPDATE activity_log SET category = 'connection', message =
            CASE WHEN message GLOB '* /api/events/calendar/* failed: *'
                 THEN substr(message, 1, instr(message, ' /api/events/calendar/') - 1) || ' /api/events/calendar/. failed: ' ||
                      substr(message, instr(message, ' failed: ') + length(' failed: '))
                 ELSE message END
         WHERE category = 'server' AND (message GLOB '* /api/events/* failed: *'
            OR message GLOB '* /api/admin/events failed: *' OR message GLOB '* /api/admin/events/* failed: *')",
    ).execute(&mut *conn).await?;
    let templates: Vec<(String, String)> = sqlx::query_as("SELECT id, sections FROM templates").fetch_all(&mut *conn).await?;
    for (id, json) in templates {
        let Ok(mut sections) = serde_json::from_str::<Vec<Section>>(&json) else { continue };
        if rename_docuseal_parties(&mut sections) {
            sqlx::query("UPDATE templates SET sections = ? WHERE id = ?")
                .bind(serde_json::to_string(&sections)?).bind(id).execute(&mut *conn).await?;
        }
    }
    Ok(())
}

//! People and their Discord accounts.

use serde::{Deserialize, Serialize};
use sqlx::{SqliteConnection, SqliteExecutor, SqlitePool};

use super::begin_write;
use crate::models::*;
use crate::util::*;

pub async fn get_person<'e>(ex: impl SqliteExecutor<'e>, id: &str) -> AppResult<Person> {
    Ok(sqlx::query_as("SELECT * FROM persons WHERE id = ?").bind(id).fetch_one(ex).await?)
}

pub async fn person_by_discord<'e>(ex: impl SqliteExecutor<'e>, discord_id: &str) -> AppResult<Option<Person>> {
    Ok(sqlx::query_as(
        "SELECT p.* FROM persons p JOIN discord_accounts d ON d.person_id = p.id WHERE d.discord_id = ?",
    )
    .bind(discord_id)
    .fetch_optional(ex)
    .await?)
}

pub async fn discord_accounts(pool: &SqlitePool, person_id: &str) -> AppResult<Vec<DiscordAccount>> {
    Ok(sqlx::query_as("SELECT * FROM discord_accounts WHERE person_id = ? ORDER BY linked_at")
        .bind(person_id)
        .fetch_all(pool)
        .await?)
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PersonSort {
    #[default]
    Name,
    Discord,
    Documents,
}

#[derive(Default, Deserialize)]
pub struct PersonQuery {
    q: Option<String>,
    #[serde(default)]
    sort: PersonSort,
    #[serde(default)]
    desc: bool,
    limit: Option<u32>,
    /// `sort_key` and `id` of the last person already shown.
    after_key: Option<String>,
    after_id: Option<String>,
}

#[derive(sqlx::FromRow, Serialize)]
pub struct PersonListItem {
    #[sqlx(flatten)]
    #[serde(flatten)]
    person: Person,
    #[sqlx(json)]
    discord_accounts: serde_json::Value,
    #[sqlx(json)]
    groups: serde_json::Value,
    submission_count: i64,
    /// Someone else has the same name (in any spelling).
    same_name: bool,
    sort_key: String,
}

/// One page of people in a stable order. The sort key is a single text, so that every order
/// can continue after the last person shown.
pub async fn list_people(pool: &SqlitePool, q: &PersonQuery) -> AppResult<Vec<PersonListItem>> {
    let like = q.q.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(|s| format!("%{s}%"));
    // people without a Discord account come last either way, and people with the same number
    // of documents stay in alphabetical order
    let key = match (q.sort, q.desc) {
        (PersonSort::Name, _) => "name_key",
        (PersonSort::Discord, false) => "COALESCE('0' || discord_label, '1')",
        (PersonSort::Discord, true) => "COALESCE('1' || discord_label, '0')",
        (PersonSort::Documents, false) => "printf('%09d ', submission_count) || name_key",
        (PersonSort::Documents, true) => "printf('%09d ', 999999999 - submission_count) || name_key",
    };
    let (after, order) = if q.desc && q.sort != PersonSort::Documents { ("<", "DESC") } else { (">", "ASC") };
    let sql = format!(
        "WITH people AS (
           SELECT p.*, (SELECT COUNT(*) FROM submissions WHERE person_id = p.id) AS submission_count,
             (SELECT MIN(lower(COALESCE(NULLIF(username, ''), discord_id))) FROM discord_accounts WHERE person_id = p.id) AS discord_label
           FROM persons p WHERE (?1 IS NULL OR p.name LIKE ?1 OR p.email LIKE ?1 OR p.zip LIKE ?1
             OR EXISTS (SELECT 1 FROM discord_accounts d WHERE d.person_id = p.id AND (d.discord_id LIKE ?1 OR d.username LIKE ?1)))),
         sorted AS (SELECT *, {key} AS sort_key FROM people),
         page AS (SELECT * FROM sorted WHERE ?2 IS NULL OR (sort_key, id) {after} (?2, ?3) ORDER BY sort_key {order}, id {order} LIMIT ?4)
         SELECT p.*, EXISTS(SELECT 1 FROM persons o WHERE o.name_key = p.name_key AND o.id <> p.id) AS same_name,
           (SELECT json_group_array(json_object('discord_id', discord_id, 'username', username,
                  'person_id', person_id, 'linked_at', linked_at) ORDER BY linked_at)
            FROM discord_accounts WHERE person_id = p.id) AS discord_accounts,
           (SELECT json_group_array(json_object('id', g.id, 'name', g.name) ORDER BY g.name)
            FROM group_members m JOIN person_groups g ON g.id = m.group_id WHERE m.person_id = p.id) AS groups
         FROM page p ORDER BY p.sort_key {order}, p.id {order}"
    );
    // only the fixed fragments above are put into the statement
    Ok(sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .bind(like)
        .bind(&q.after_key)
        .bind(&q.after_id)
        .bind(i64::from(q.limit.unwrap_or(1000).clamp(1, 1000)))
        .fetch_all(pool)
        .await?)
}

pub fn validate_discord_id(id: &str) -> AppResult<()> {
    if id.len() < 5 || id.len() > 25 || !id.chars().all(|c| c.is_ascii_digit()) {
        return Err(AppError::bad_request(format!("'{id}' is not a valid Discord id")));
    }
    Ok(())
}

pub fn validate_person_name(name: &str) -> AppResult<String> {
    let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
    if normalize_name(&name).len() < 3 || name.chars().count() > 120 {
        return Err(AppError::bad_request("please provide a full name (3-120 characters)"));
    }
    Ok(name)
}

/// Normalizes a zip / postal code ("12 345" -> "12345"); `None` if empty.
pub fn normalize_zip(zip: Option<&str>) -> AppResult<Option<String>> {
    let Some(z) = zip else { return Ok(None) };
    let z: String = z.chars().filter(|c| !c.is_whitespace()).collect::<String>().to_uppercase();
    if z.is_empty() {
        return Ok(None);
    }
    if z.len() < 3 || z.len() > 10 || !z.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
        return Err(AppError::bad_request("please enter a valid zip code"));
    }
    Ok(Some(z))
}

pub async fn create_person<'e>(ex: impl SqliteExecutor<'e>, name: &str, email: Option<&str>, zip: Option<&str>) -> AppResult<Person> {
    let name = validate_person_name(name)?;
    let zip = normalize_zip(zip)?;
    Ok(sqlx::query_as("INSERT INTO persons (id, name, email, zip, created_at, name_key) VALUES (?, ?, ?, ?, ?, ?) RETURNING *")
        .bind(new_id())
        .bind(&name)
        .bind(email)
        .bind(zip)
        .bind(now())
        .bind(normalize_name(&name))
        .fetch_one(ex)
        .await?)
}

/// A person as entered by staff.
#[derive(Deserialize)]
pub struct PersonInput {
    name: String,
    email: Option<String>,
    zip: Option<String>,
    discord_id: Option<String>,
    notes: Option<String>,
}

/// Creates a person together with their Discord account, if one is given.
pub async fn create_person_with_account(pool: &SqlitePool, input: &PersonInput) -> AppResult<Person> {
    let mut tx = begin_write(pool).await?;
    let p = create_person(&mut *tx, &input.name, input.email.as_deref().filter(|e| !e.is_empty()), input.zip.as_deref()).await?;
    if let Some(d) = input.discord_id.as_deref().map(str::trim).filter(|d| !d.is_empty()) {
        attach_discord(&mut tx, &p.id, d, None).await?;
    }
    tx.commit().await?;
    Ok(p)
}

/// Changes a person's details. Returns the person before and after.
pub async fn update_person(pool: &SqlitePool, id: &str, input: &PersonInput) -> AppResult<(Person, Person)> {
    let name = validate_person_name(&input.name)?;
    let zip = normalize_zip(input.zip.as_deref())?;
    let mut tx = begin_write(pool).await?;
    let old = get_person(&mut *tx, id).await?;
    let new = sqlx::query_as("UPDATE persons SET name = ?, name_key = ?, email = ?, zip = ?, notes = COALESCE(?, notes) WHERE id = ? RETURNING *")
        .bind(&name)
        .bind(normalize_name(&name))
        .bind(input.email.as_deref().filter(|e| !e.is_empty()))
        .bind(zip)
        .bind(&input.notes)
        .bind(id)
        .fetch_one(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok((old, new))
}

/// Deletes a person with all their documents. Returns their name.
pub async fn delete_person(pool: &SqlitePool, id: &str) -> AppResult<String> {
    Ok(sqlx::query_scalar("DELETE FROM persons WHERE id = ? RETURNING name").bind(id).fetch_one(pool).await?)
}

/// Links an account to a person, or refreshes its username if it already is theirs.
pub async fn attach_discord(conn: &mut SqliteConnection, person_id: &str, discord_id: &str, username: Option<&str>) -> AppResult<()> {
    validate_discord_id(discord_id)?;
    if let Some(existing) = person_by_discord(&mut *conn, discord_id).await?
        && existing.id != person_id {
            return Err(AppError::conflict("discord_taken", format!("this Discord account belongs to {}. Unlink it there first, or merge the two people", existing.name)));
        }
    sqlx::query("INSERT INTO discord_accounts (discord_id, person_id, username, linked_at) VALUES (?, ?, ?, ?)
                 ON CONFLICT(discord_id) DO UPDATE SET username = COALESCE(excluded.username, username)")
        .bind(discord_id)
        .bind(person_id)
        .bind(username)
        .bind(now())
        .execute(conn)
        .await?;
    Ok(())
}

/// Links an account that nobody else has. Two people are only joined by an explicit merge.
pub async fn add_discord_account(pool: &SqlitePool, person_id: &str, discord_id: &str, username: Option<&str>) -> AppResult<Person> {
    let mut tx = begin_write(pool).await?;
    let p = get_person(&mut *tx, person_id).await?;
    attach_discord(&mut tx, person_id, discord_id, username).await?;
    tx.commit().await?;
    Ok(p)
}

/// Unlinks an account and returns the person it belonged to.
pub async fn remove_discord_account(pool: &SqlitePool, discord_id: &str) -> AppResult<Person> {
    let person_id: String = sqlx::query_scalar("DELETE FROM discord_accounts WHERE discord_id = ? RETURNING person_id").bind(discord_id).fetch_one(pool).await?;
    get_person(pool, &person_id).await
}

/// Creates the person for a Discord account if needed. A registered person keeps their
/// name: it identifies them on signed documents and general links, so only staff change it
/// (repeating the registered name in another spelling is accepted). A ZIP code is only
/// added when none is on file, and the Discord username is refreshed. `actor` is named in the
/// activity log when a person is created.
pub async fn upsert_discord_person(
    pool: &SqlitePool,
    actor: &str,
    discord_id: &str,
    name: Option<&str>,
    username: Option<&str>,
    zip: Option<&str>,
) -> AppResult<Person> {
    validate_discord_id(discord_id)?;
    let zip = normalize_zip(zip)?;
    let mut tx = begin_write(pool).await?;
    let known = person_by_discord(&mut *tx, discord_id).await?;
    let created = known.is_none();
    let id = match known {
        Some(p) => {
            if let Some(n) = name {
                let n = validate_person_name(n)?;
                if normalize_name(&n) != normalize_name(&p.name) {
                    return Err(AppError::conflict(
                        "already_registered",
                        format!("You are already registered as {}. Ask the staff to change your registered name.", p.name),
                    ));
                }
            }
            if let (Some(z), None) = (&zip, &p.zip) {
                sqlx::query("UPDATE persons SET zip = ? WHERE id = ? AND zip IS NULL").bind(z).bind(&p.id).execute(&mut *tx).await?;
            }
            p.id
        }
        None => {
            let Some(n) = name else {
                return Err(AppError::conflict("name_required", "this Discord account is not registered yet; a name is required"));
            };
            create_person(&mut *tx, n, None, zip.as_deref()).await?.id
        }
    };
    attach_discord(&mut tx, &id, discord_id, username).await?;
    let p = get_person(&mut *tx, &id).await?;
    tx.commit().await?;
    if created {
        crate::activity::info(pool, "person", Some(actor), format!("person {} registered with Discord account {discord_id}", p.name)).await;
    }
    Ok(p)
}

/// Moves everything from `from` into `into` and deletes `from`. `into` takes over the ZIP code
/// and e-mail address if it has none (a general link then finds the merged person again), and
/// the notes are joined.
pub async fn merge_persons(pool: &SqlitePool, from: &str, into: &str) -> AppResult<Person> {
    let mut tx = begin_write(pool).await?;
    if from != into {
        merge_in(&mut tx, from, into).await?;
    }
    let p = get_person(&mut *tx, into).await?;
    tx.commit().await?;
    Ok(p)
}

async fn merge_in(tx: &mut SqliteConnection, from: &str, into: &str) -> AppResult<()> {
    let source = get_person(&mut *tx, from).await?;
    let target = get_person(&mut *tx, into).await?;
    let notes = [target.notes.trim(), source.notes.trim()].into_iter().filter(|n| !n.is_empty()).collect::<Vec<_>>().join("\n");
    sqlx::query("UPDATE submissions SET person_id = ? WHERE person_id = ?").bind(into).bind(from).execute(&mut *tx).await?;
    sqlx::query("UPDATE discord_accounts SET person_id = ? WHERE person_id = ?").bind(into).bind(from).execute(&mut *tx).await?;
    sqlx::query("INSERT OR IGNORE INTO group_members (person_id, group_id) SELECT ?, group_id FROM group_members WHERE person_id = ?")
        .bind(into).bind(from).execute(&mut *tx).await?;
    sqlx::query("UPDATE persons SET zip = COALESCE(zip, ?), email = COALESCE(NULLIF(email, ''), ?), notes = ? WHERE id = ?")
        .bind(&source.zip).bind(&source.email).bind(notes).bind(into).execute(&mut *tx).await?;
    sqlx::query("DELETE FROM persons WHERE id = ?").bind(from).execute(&mut *tx).await?;
    Ok(())
}

/// Links a new Discord account to the person owning an old (lost) one. If the new account
/// already has its own person (e.g. it registered again), that person is merged into the old.
pub async fn link_discord_accounts(
    pool: &SqlitePool,
    old_discord_id: &str,
    new_discord_id: &str,
    new_username: Option<&str>,
) -> AppResult<Person> {
    validate_discord_id(old_discord_id)?;
    validate_discord_id(new_discord_id)?;
    let mut tx = begin_write(pool).await?;
    let old = person_by_discord(&mut *tx, old_discord_id)
        .await?
        .ok_or_else(|| AppError::not_found(format!("no person is linked to Discord id {old_discord_id}")))?;
    if let Some(new) = person_by_discord(&mut *tx, new_discord_id).await?
        && new.id != old.id
    {
        merge_in(&mut tx, &new.id, &old.id).await?;
    }
    attach_discord(&mut tx, &old.id, new_discord_id, new_username).await?;
    let p = get_person(&mut *tx, &old.id).await?;
    tx.commit().await?;
    Ok(p)
}

/// All persons whose name matches (normalized) the given name, through the indexed `name_key`.
pub async fn persons_by_name<'e>(ex: impl SqliteExecutor<'e>, name: &str) -> AppResult<Vec<Person>> {
    Ok(sqlx::query_as("SELECT * FROM persons WHERE name_key = ? ORDER BY created_at, id")
        .bind(normalize_name(name))
        .fetch_all(ex)
        .await?)
}

pub enum Identified {
    Person(Person),
    /// Every general-link signer confirms their name with their ZIP code.
    NeedZip,
}

/// Identifies a signer of a general (QR) link by name and ZIP code, or registers them. The ZIP code is always
/// required and must match the one on file, so knowing a member's name is not enough to sign
/// as them, and the answer to a request without one does not reveal whether the name exists.
/// A registered namesake without a ZIP code on file is no match either: the signer becomes a
/// new person and never reaches the namesake's documents. Staff can merge the two.
///
/// The lookup and the creation share one write lock. The callback applies the QR creation
/// limit only if this request actually needs a new person.
pub async fn identify_or_create_person(
    pool: &SqlitePool, name: &str, zip: Option<&str>, before_create: impl FnOnce() -> AppResult<()>,
) -> AppResult<Identified> {
    let name = validate_person_name(name)?;
    if name.split_whitespace().count() < 2 {
        return Err(AppError::bad_request("please enter your first and last name"));
    }
    let Some(zip) = normalize_zip(zip)? else { return Ok(Identified::NeedZip) };
    let mut tx = begin_write(pool).await?;
    let mut hits: Vec<Person> = persons_by_name(&mut *tx, &name).await?.into_iter().filter(|p| p.zip.as_deref() == Some(zip.as_str())).collect();
    match hits.len() {
        1 => Ok(Identified::Person(hits.remove(0))),
        0 => {
            before_create()?;
            let p = create_person(&mut *tx, &name, None, Some(&zip)).await?;
            tx.commit().await?;
            crate::activity::info(pool, "person", None, format!("person {} registered through a general link", p.name)).await;
            Ok(Identified::Person(p))
        }
        _ => Err(AppError::conflict("ambiguous", "we could not identify you unambiguously - please contact the staff")),
    }
}

PRAGMA foreign_keys = ON;

CREATE TABLE IF NOT EXISTS templates (
    id            TEXT PRIMARY KEY,
    slug          TEXT NOT NULL UNIQUE,
    name          TEXT NOT NULL,
    description   TEXT NOT NULL DEFAULT '',
    category      TEXT NOT NULL DEFAULT 'standard' CHECK (category IN ('standard', 'handout')),
    validity_days INTEGER,
    page_count    INTEGER NOT NULL,
    pdf_sha256    TEXT NOT NULL,
    fields        TEXT NOT NULL DEFAULT '[]',
    sections      TEXT NOT NULL DEFAULT '[]',
    source        TEXT,
    archived      INTEGER NOT NULL DEFAULT 0,
    created_at    TEXT NOT NULL,
    updated_at    TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS persons (
    id         TEXT PRIMARY KEY,
    name       TEXT NOT NULL,
    email      TEXT,
    zip        TEXT,
    notes      TEXT NOT NULL DEFAULT '',
    created_at TEXT NOT NULL,
    -- util::normalize_name(name), kept in step with `name` by every write
    name_key   TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_persons_name_key ON persons(name_key);

CREATE TABLE IF NOT EXISTS person_groups (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL COLLATE NOCASE UNIQUE
);
CREATE TABLE IF NOT EXISTS group_members (
    person_id TEXT NOT NULL REFERENCES persons(id) ON DELETE CASCADE,
    group_id TEXT NOT NULL REFERENCES person_groups(id) ON DELETE CASCADE,
    PRIMARY KEY (person_id, group_id)
);
CREATE INDEX IF NOT EXISTS idx_group_members_group ON group_members(group_id, person_id);
CREATE TABLE IF NOT EXISTS group_requirements (
    group_id TEXT NOT NULL REFERENCES person_groups(id) ON DELETE CASCADE,
    template_id TEXT NOT NULL REFERENCES templates(id) ON DELETE CASCADE,
    PRIMARY KEY (group_id, template_id)
);
CREATE INDEX IF NOT EXISTS idx_persons_name ON persons(name COLLATE NOCASE, id);

-- Keep PDF cleanup retryable if the process stops after committing a deletion.
CREATE TABLE IF NOT EXISTS deleted_template_pdfs (id TEXT PRIMARY KEY);
CREATE TRIGGER IF NOT EXISTS queue_deleted_template_pdf AFTER DELETE ON templates BEGIN
    INSERT OR IGNORE INTO deleted_template_pdfs (id) VALUES (OLD.id);
END;

CREATE TABLE IF NOT EXISTS discord_accounts (
    discord_id TEXT PRIMARY KEY,
    person_id  TEXT NOT NULL REFERENCES persons(id) ON DELETE CASCADE,
    username   TEXT,
    linked_at  TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_discord_person ON discord_accounts(person_id);

CREATE TABLE IF NOT EXISTS submissions (
    id              TEXT PRIMARY KEY,
    template_id     TEXT NOT NULL REFERENCES templates(id) ON DELETE CASCADE,
    person_id       TEXT NOT NULL REFERENCES persons(id) ON DELETE CASCADE,
    token           TEXT NOT NULL UNIQUE,
    status          TEXT NOT NULL DEFAULT 'pending',   -- pending | completed | revoked
    failed_attempts INTEGER NOT NULL DEFAULT 0,
    source          TEXT,
    created_at      TEXT NOT NULL,
    updated_at      TEXT NOT NULL,
    completed_at    TEXT
);
CREATE INDEX IF NOT EXISTS idx_sub_person ON submissions(person_id, template_id);
CREATE INDEX IF NOT EXISTS idx_sub_updated ON submissions(updated_at DESC, id DESC);

-- Match service::validity: a completion without a timestamp or validity never expires.
CREATE VIEW IF NOT EXISTS document_status AS
SELECT s.*, CASE WHEN s.status = 'completed'
    AND julianday(s.completed_at) + t.validity_days <= julianday('now')
    THEN 'expired' ELSE s.status END AS effective_status
FROM submissions s JOIN templates t ON t.id = s.template_id;

-- One row per filled field. Signatures are stored as small PNGs.
CREATE TABLE IF NOT EXISTS field_values (
    submission_id TEXT NOT NULL REFERENCES submissions(id) ON DELETE CASCADE,
    field_id      TEXT NOT NULL,
    value         TEXT NOT NULL DEFAULT '',
    image         BLOB,
    round_id      INTEGER NOT NULL,
    PRIMARY KEY (submission_id, field_id)
);

-- Every time someone submits (signs / continues) a form a round is recorded (audit trail).
CREATE TABLE IF NOT EXISTS rounds (
    id            INTEGER PRIMARY KEY AUTOINCREMENT,
    submission_id TEXT NOT NULL REFERENCES submissions(id) ON DELETE CASCADE,
    sections      TEXT NOT NULL DEFAULT '[]',
    signer_name   TEXT NOT NULL,
    ip            TEXT NOT NULL DEFAULT '',
    user_agent    TEXT NOT NULL DEFAULT '',
    created_at    TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_rounds_submission ON rounds(submission_id, id);

CREATE TABLE IF NOT EXISTS signer_sessions (
    token_hash    TEXT PRIMARY KEY,
    submission_id TEXT NOT NULL REFERENCES submissions(id) ON DELETE CASCADE,
    expires_at    TEXT NOT NULL,
    -- QR sessions: the page address used instead of the personal link token
    handle        TEXT
);
CREATE INDEX IF NOT EXISTS idx_signer_sessions_submission ON signer_sessions(submission_id);
CREATE UNIQUE INDEX IF NOT EXISTS idx_signer_sessions_handle ON signer_sessions(handle) WHERE handle IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_signer_sessions_expiry ON signer_sessions(expires_at);

CREATE TABLE IF NOT EXISTS api_keys (
    id           TEXT PRIMARY KEY,
    name         TEXT NOT NULL,
    key_hash     TEXT NOT NULL UNIQUE,
    access       TEXT NOT NULL DEFAULT 'full' CHECK (access IN ('full', 'status')),
    created_by   TEXT,
    created_at   TEXT NOT NULL,
    last_used_at TEXT,
    expires_at   TEXT
);

-- Users of the admin UI, authenticated via OIDC (authentik). Role is derived from groups.
CREATE TABLE IF NOT EXISTS users (
    id            TEXT PRIMARY KEY,
    sub           TEXT NOT NULL UNIQUE,
    username      TEXT NOT NULL,
    name          TEXT NOT NULL DEFAULT '',
    email         TEXT,
    role          TEXT NOT NULL,          -- admin | staff
    created_at    TEXT NOT NULL,
    last_login_at TEXT NOT NULL,
    sessions_revoked_at TEXT
);

CREATE TABLE IF NOT EXISTS user_sessions (
    token_hash TEXT PRIMARY KEY,
    user_id    TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    expires_at TEXT NOT NULL,
    issuer     TEXT
);
CREATE INDEX IF NOT EXISTS idx_user_sessions_user ON user_sessions(user_id);
CREATE INDEX IF NOT EXISTS idx_user_sessions_expiry ON user_sessions(expires_at);

CREATE TABLE IF NOT EXISTS oidc_states (
    state      TEXT PRIMARY KEY,
    verifier   TEXT NOT NULL,
    nonce      TEXT NOT NULL,
    next       TEXT NOT NULL,
    created_at TEXT NOT NULL
);

-- General (non-personal) links to a template, e.g. printed as QR code. Whoever opens it
-- identifies by name and zip code and signs on the spot.
CREATE TABLE IF NOT EXISTS public_links (
    id          TEXT PRIMARY KEY,
    template_id TEXT NOT NULL REFERENCES templates(id) ON DELETE CASCADE,
    token       TEXT NOT NULL UNIQUE,
    label       TEXT NOT NULL DEFAULT '',
    active      INTEGER NOT NULL DEFAULT 1,
    expires_at  TEXT,
    uses        INTEGER NOT NULL DEFAULT 0,
    created_by  TEXT,
    created_at  TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_public_links_template ON public_links(template_id, created_at);

CREATE TABLE IF NOT EXISTS settings (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
);

-- Recent actions and errors shown in the admin UI (see activity.rs); pruned to the newest entries.
CREATE TABLE IF NOT EXISTS activity_log (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    created_at TEXT NOT NULL,
    level      TEXT NOT NULL,          -- info | warn | error
    category   TEXT NOT NULL,          -- import | export | backup | template | document | person | signing | api | server
    actor      TEXT,
    message    TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_activity_level_time ON activity_log(level, created_at);

-- Source lookups and template-scoped document operations also run on existing databases.
CREATE INDEX IF NOT EXISTS idx_templates_source ON templates(source);
CREATE INDEX IF NOT EXISTS idx_submissions_source ON submissions(source);
CREATE INDEX IF NOT EXISTS idx_persons_email_lower ON persons(lower(email));
CREATE INDEX IF NOT EXISTS idx_sub_template_status ON submissions(template_id, status, completed_at);

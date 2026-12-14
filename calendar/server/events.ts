import { Database } from 'bun:sqlite';
import { createHash, randomBytes, timingSafeEqual } from 'node:crypto';
import ical, { ICalEventStatus } from 'ical-generator';
import { scrubSnapshot } from './snapshot';
import type { CalendarEvent, EventInput } from '../src/lib/events';

export class HttpError extends Error {
  constructor(public status: number, message: string, public code?: string) {
    super(message);
  }
}

function field(value: unknown, name: string, limit: number) {
  if (typeof value !== 'string' || [...value].length > limit || /[\x00-\x08\x0B\x0C\x0E-\x1F]/.test(value)) {
    throw new HttpError(400, `${name} must be text of at most ${limit} characters.`);
  }
  return value.trim().replace(/\r\n?/g, '\n');
}

function validDate(value: string) {
  const date = new Date(value + 'T00:00:00Z');
  return /^\d{4}-\d{2}-\d{2}$/.test(value) && !isNaN(+date) && date.toISOString().startsWith(value);
}

function eventDate(value: unknown, allDay: boolean, name: string) {
  if (typeof value === 'string') {
    if (allDay && validDate(value)) return value;
    const timestamp = /^\d{4}-\d{2}-\d{2}T(?:[01]\d|2[0-3]):[0-5]\d:[0-5]\d(?:\.\d{1,9})?(?:Z|[+-](?:[01]\d|2[0-3]):[0-5]\d)$/i;
    if (!allDay && timestamp.test(value) && validDate(value.slice(0, 10))) {
      const utc = new Date(value).toISOString();
      if (utc.length === 24) return utc;
    }
  }
  throw new HttpError(400, `${name} must be ${allDay ? 'a date (YYYY-MM-DD)' : 'an ISO timestamp with seconds and a time zone'}.`);
}

export function parseEvent(raw: unknown, defaults?: Partial<EventInput>): Required<EventInput> {
  if (!raw || typeof raw !== 'object' || Array.isArray(raw)) {
    throw new HttpError(400, 'Expected an event object.');
  }
  const input = { all_day: false, description: '', location: '', status: 'scheduled', ...defaults, ...raw } as Record<string, unknown>;
  const title = field(input.title, 'Title', 160);
  if (!title) throw new HttpError(400, 'Title is required.');
  if (typeof input.all_day !== 'boolean') throw new HttpError(400, 'all_day must be a boolean.');
  if (input.status !== 'scheduled' && input.status !== 'cancelled') throw new HttpError(400, 'Invalid event status.');
  const startsAt = eventDate(input.starts_at, input.all_day, 'Start');
  const endsAt = eventDate(input.ends_at, input.all_day, 'End');
  if (endsAt <= startsAt) throw new HttpError(400, 'End must be after start.');
  return {
    title,
    description: field(input.description, 'Description', 4000),
    location: field(input.location, 'Location', 250),
    starts_at: startsAt,
    ends_at: endsAt,
    all_day: input.all_day,
    status: input.status,
  };
}

export function matchesEtag(request: Request, etag: string) {
  const normalize = (value: string) => value.trim().replace(/^W\//, '');
  return (request.headers.get('If-None-Match') ?? '').split(',').some((value) => value.trim() === '*' || normalize(value) === normalize(etag));
}

export interface EventRange { from?: string; to?: string }
export function parseEventRange(params: URLSearchParams): EventRange {
  const range: EventRange = {};
  for (const key of ['from', 'to'] as const) {
    const value = params.get(key);
    if (value !== null) range[key] = validDate(value) ? value + 'T00:00:00.000Z' : eventDate(value, false, key);
  }
  if (range.from && range.to && range.from >= range.to) throw new HttpError(400, 'to must be after from.');
  return range;
}

/** The default shared calendar used by pdfsign, the admin token API and `CALENDAR_FEED_TOKEN`. */
export const SHARED = 'shared';
const MAX_CALENDARS = 20;

type StoredEvent = Omit<CalendarEvent, 'all_day'> & { all_day: number; calendar_id: string; deleted_at: string | null };
interface OwnCalendar { id: string; name: string; created_at: string }
export interface StoredCalendar extends OwnCalendar { owner: string; owner_issuer: string; is_shared: 0 | 1 }
export interface UiSession { issuer: string; sub: string; name: string; shared_editor: boolean; expires_at: number }

export function parseCalendarName(value: unknown) {
  const name = typeof value === 'string' ? value.trim() : '';
  if (!name || [...name].length > 80 || /[\x00-\x1f\x7f]/.test(name)) {
    throw new HttpError(400, 'Calendar name must be a single line of 1 to 80 characters.');
  }
  return name;
}
type Phase = 'upcoming' | 'ongoing' | 'ended' | 'cancelled';
type Rsvp = 'going' | 'maybe' | 'declined';
export type Scope = 'read' | 'write' | 'calendar';
type EventDetail = StoredEvent & { phase: Phase; going: number; maybe: number; declined: number; my_rsvp: Rsvp | null };
type WebhookType = 'event.created' | 'event.updated' | 'event.deleted';

export interface Delivery {
  id: string;
  type: WebhookType;
  body: string;
  attempts: number;
}

function publicEvent(row: StoredEvent): CalendarEvent {
  return {
    id: row.id,
    title: row.title,
    description: row.description,
    location: row.location,
    starts_at: row.starts_at,
    ends_at: row.ends_at,
    all_day: Boolean(row.all_day),
    status: row.status,
    revision: row.revision,
    created_at: row.created_at,
    updated_at: row.updated_at,
  };
}

function pdfsignEvent(row: EventDetail) {
  return {
    ...publicEvent(row),
    starts_at: row.starts_at.replace(/\.000Z$/, 'Z'),
    ends_at: row.ends_at.replace(/\.000Z$/, 'Z'),
    phase: row.phase,
    going: row.going,
    maybe: row.maybe,
    declined: row.declined,
    my_rsvp: row.my_rsvp ?? undefined,
  };
}

export function openCalendar(filename: string, webhookEnabled: boolean, issuer = '') {
  const db = new Database(filename, { strict: true });
  db.exec(`
    PRAGMA journal_mode = WAL;
    PRAGMA busy_timeout = 5000;
    PRAGMA foreign_keys = ON;
    CREATE TABLE IF NOT EXISTS events (
      id TEXT PRIMARY KEY,
      title TEXT NOT NULL,
      description TEXT NOT NULL,
      location TEXT NOT NULL,
      starts_at TEXT NOT NULL,
      ends_at TEXT NOT NULL,
      all_day INTEGER NOT NULL CHECK (all_day IN (0, 1)),
      status TEXT NOT NULL DEFAULT 'scheduled' CHECK (status IN ('scheduled', 'cancelled')),
      revision INTEGER NOT NULL DEFAULT 0,
      created_at TEXT NOT NULL,
      updated_at TEXT NOT NULL,
      deleted_at TEXT
    );
    CREATE INDEX IF NOT EXISTS events_starts ON events(starts_at, id);
    CREATE TABLE IF NOT EXISTS calendar_create_requests (
      calendar_id TEXT NOT NULL,
      key TEXT NOT NULL,
      request TEXT NOT NULL,
      response TEXT NOT NULL,
      PRIMARY KEY (calendar_id, key)
    );
    CREATE TABLE IF NOT EXISTS webhook_outbox (
      id TEXT PRIMARY KEY,
      type TEXT NOT NULL,
      body TEXT NOT NULL,
      attempts INTEGER NOT NULL DEFAULT 0,
      next_attempt INTEGER
    );
    CREATE INDEX IF NOT EXISTS webhook_due ON webhook_outbox(next_attempt);
  `);
  db.transaction(() => {
    db.exec(`
      CREATE TABLE IF NOT EXISTS event_rsvps (
        event_id TEXT NOT NULL REFERENCES events(id),
        user_id TEXT NOT NULL,
        response TEXT NOT NULL CHECK (response IN ('going', 'maybe', 'declined')),
        PRIMARY KEY (event_id, user_id)
      );
      CREATE TABLE IF NOT EXISTS event_credentials (
        id TEXT PRIMARY KEY NOT NULL,
        name TEXT NOT NULL,
        scope TEXT NOT NULL CHECK (scope IN ('read', 'write', 'calendar')),
        token_hash TEXT NOT NULL UNIQUE,
        created_at TEXT NOT NULL,
        created_by TEXT NOT NULL
      );
      CREATE TABLE IF NOT EXISTS pdfsign_create_requests (
        actor TEXT NOT NULL,
        key TEXT NOT NULL,
        fingerprint TEXT NOT NULL,
        event_id TEXT NOT NULL REFERENCES events(id),
        PRIMARY KEY (actor, key)
      );
      CREATE VIEW IF NOT EXISTS event_details AS
      SELECT events.*,
        CASE WHEN status = 'cancelled' THEN 'cancelled'
          WHEN julianday(ends_at) <= julianday('now') THEN 'ended'
          WHEN julianday(starts_at) <= julianday('now') THEN 'ongoing'
          ELSE 'upcoming' END AS phase,
        (SELECT count(*) FROM event_rsvps WHERE event_id = events.id AND response = 'going') AS going,
        (SELECT count(*) FROM event_rsvps WHERE event_id = events.id AND response = 'maybe') AS maybe,
        (SELECT count(*) FROM event_rsvps WHERE event_id = events.id AND response = 'declined') AS declined
      FROM events;
    `);
  }).immediate();
  db.transaction(() => {
    // Calendars before per-user calendars hold only shared events.
    const columns = db.query<{ name: string }, []>('SELECT name FROM pragma_table_info(\'events\')').all();
    if (!columns.some((column) => column.name === 'calendar_id')) {
      db.exec(`ALTER TABLE events ADD COLUMN calendar_id TEXT NOT NULL DEFAULT '${SHARED}'`);
    }
    db.exec(`
      CREATE INDEX IF NOT EXISTS events_calendar ON events(calendar_id, starts_at, id);
      CREATE TABLE IF NOT EXISTS calendars (
        id TEXT PRIMARY KEY NOT NULL,
        owner TEXT NOT NULL,
        name TEXT NOT NULL,
        created_at TEXT NOT NULL,
        is_shared INTEGER NOT NULL DEFAULT 0 CHECK (is_shared IN (0, 1))
      );
      CREATE INDEX IF NOT EXISTS calendars_owner ON calendars(owner, created_at);
      CREATE TABLE IF NOT EXISTS calendar_api_tokens (
        calendar_id TEXT PRIMARY KEY NOT NULL,
        token_hash TEXT NOT NULL UNIQUE,
        created_at TEXT NOT NULL
      );
      CREATE TABLE IF NOT EXISTS calendar_users (
        sub TEXT PRIMARY KEY NOT NULL,
        name TEXT NOT NULL,
        first_login_at TEXT NOT NULL,
        last_login_at TEXT NOT NULL
      );
      CREATE TABLE IF NOT EXISTS ui_sessions (
        token_hash TEXT PRIMARY KEY NOT NULL,
        sub TEXT NOT NULL,
        name TEXT NOT NULL,
        shared_editor INTEGER NOT NULL CHECK (shared_editor IN (0, 1)),
        expires_at INTEGER NOT NULL
      );
      CREATE TABLE IF NOT EXISTS oidc_logins (
        state TEXT PRIMARY KEY NOT NULL,
        verifier TEXT NOT NULL,
        nonce TEXT NOT NULL,
        created_at INTEGER NOT NULL
      );
    `);
    const calendarColumns = db.query<{ name: string }, []>("SELECT name FROM pragma_table_info('calendars')").all();
    if (!calendarColumns.some((column) => column.name === 'is_shared')) {
      db.exec('ALTER TABLE calendars ADD COLUMN is_shared INTEGER NOT NULL DEFAULT 0 CHECK (is_shared IN (0, 1))');
    }
  }).immediate();

  // Attribute legacy identities once, to the provider configured during this upgrade.
  db.transaction(() => {
    const has = (table: string, name: string) => db.query<{ name: string }, []>(`SELECT name FROM pragma_table_info('${table}')`).all().some((c) => c.name === name);
    if (!has('calendars', 'owner_issuer')) {
      db.exec("ALTER TABLE calendars ADD COLUMN owner_issuer TEXT NOT NULL DEFAULT ''");
      db.query('UPDATE calendars SET owner_issuer = ?').run(issuer);
    }
    if (!has('calendar_users', 'issuer')) {
      db.exec(`ALTER TABLE calendar_users RENAME TO calendar_users_legacy;
        CREATE TABLE calendar_users (issuer TEXT NOT NULL, sub TEXT NOT NULL, name TEXT NOT NULL,
          first_login_at TEXT NOT NULL, last_login_at TEXT NOT NULL, PRIMARY KEY (issuer, sub));`);
      db.query('INSERT INTO calendar_users SELECT ?, sub, name, first_login_at, last_login_at FROM calendar_users_legacy').run(issuer);
      db.exec('DROP TABLE calendar_users_legacy');
    }
    if (!has('ui_sessions', 'issuer')) {
      db.exec("ALTER TABLE ui_sessions ADD COLUMN issuer TEXT NOT NULL DEFAULT ''");
      db.query('UPDATE ui_sessions SET issuer = ?').run(issuer);
    }
    if (!has('webhook_outbox', 'failed_at')) db.exec('ALTER TABLE webhook_outbox ADD COLUMN failed_at INTEGER');
    db.query('UPDATE webhook_outbox SET failed_at = ? WHERE next_attempt IS NULL AND failed_at IS NULL').run(Date.now());
    db.exec(`CREATE TABLE IF NOT EXISTS calendar_feed_tokens (
      calendar_id TEXT PRIMARY KEY NOT NULL, token_hash TEXT NOT NULL, created_at TEXT NOT NULL);
      CREATE INDEX IF NOT EXISTS calendars_identity ON calendars(owner_issuer, owner, created_at);
      CREATE INDEX IF NOT EXISTS events_range_start ON events(calendar_id, all_day, starts_at) WHERE deleted_at IS NULL;
      CREATE INDEX IF NOT EXISTS events_range_end ON events(calendar_id, all_day, ends_at) WHERE deleted_at IS NULL;
      CREATE INDEX IF NOT EXISTS webhook_failed ON webhook_outbox(failed_at) WHERE next_attempt IS NULL;
      DELETE FROM oidc_logins;`);
  }).immediate();

  const findStoredCalendar = db.query<StoredCalendar, [string]>('SELECT * FROM calendars WHERE id = ?');
  const find = db.query<StoredEvent, [string, string]>('SELECT * FROM events WHERE id = ? AND calendar_id = ? AND deleted_at IS NULL');
  const findCalendar = db.query<{ calendar_id: string }, [string]>('SELECT calendar_id FROM events WHERE id = ? AND deleted_at IS NULL');
  const list = db.query<StoredEvent, [string]>('SELECT * FROM events WHERE calendar_id = ? AND deleted_at IS NULL ORDER BY starts_at, id');
  const ranged = db.query<StoredEvent, [string, number, string, string]>(`
    SELECT * FROM events WHERE calendar_id = ?1 AND all_day = ?2 AND deleted_at IS NULL
      AND ends_at > ?3 AND starts_at < ?4 ORDER BY starts_at, id`);
  // Subscribers replace their copy with each download, so deleted events are left out rather than sent as cancelled.
  const feed = db.query<StoredEvent, [string, number, string]>(
    'SELECT * FROM events WHERE calendar_id = ?1 AND deleted_at IS NULL AND (?2 = 0 OR ends_at >= ?3) ORDER BY starts_at, id',
  );
  const enqueue = db.query('INSERT INTO webhook_outbox (id, type, body, next_attempt) VALUES (?, ?, ?, ?)');
  const nextDelivery = db.query<Delivery, [number]>(`
    SELECT id, type, body, attempts FROM webhook_outbox
    WHERE next_attempt <= ? ORDER BY next_attempt, rowid LIMIT 1
  `);
  const delivered = db.query('DELETE FROM webhook_outbox WHERE id = ?');
  const retry = db.query('UPDATE webhook_outbox SET attempts = ?, next_attempt = ?, failed_at = ? WHERE id = ?');
  const findRequest = db.query<{ request: string; response: string }, [string, string]>(
    'SELECT request, response FROM calendar_create_requests WHERE calendar_id = ? AND key = ?',
  );
  const saveRequest = db.query('INSERT INTO calendar_create_requests (calendar_id, key, request, response) VALUES (?, ?, ?, ?)');
  const insert = db.query(`
    INSERT INTO events (id, title, description, location, starts_at, ends_at, all_day, status, created_at, updated_at, calendar_id)
    VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
  `);
  const update = db.query(`
    UPDATE events SET title = ?, description = ?, location = ?, starts_at = ?, ends_at = ?, all_day = ?,
      status = ?, revision = ?, updated_at = ? WHERE id = ?
  `);
  const remove = db.query('UPDATE events SET deleted_at = ?, updated_at = ?, revision = ? WHERE id = ?');

  function get(id: string, calendar = SHARED) {
    const event = find.get(id, calendar);
    if (!event) throw new HttpError(404, 'Event not found.');
    return publicEvent(event);
  }

  function requireRevision(event: CalendarEvent, expected: string | null) {
    if (expected !== null && expected !== `"${event.revision}"`) {
      throw new HttpError(412, 'This event has changed. Reload it before saving.');
    }
  }

  function recordChange(type: WebhookType, event: CalendarEvent, calendar: string) {
    // Personal calendars stay private to their owner.
    if (!webhookEnabled || calendar !== SHARED) return;
    const id = crypto.randomUUID();
    const body = JSON.stringify({ id, type, occurred_at: event.updated_at, event });
    enqueue.run(id, type, body, Date.now());
  }

  const detail = db.query<EventDetail, [string | null, string]>(`
    SELECT event_details.*, (SELECT response FROM event_rsvps WHERE event_id = id AND user_id = ?1) AS my_rsvp
    FROM event_details WHERE id = ?2 AND calendar_id = '${SHARED}' AND deleted_at IS NULL
  `);
  function getDetail(id: string, user: string | null = null) {
    const event = detail.get(user, id);
    if (!event) throw new HttpError(404, 'Event not found.', 'not_found');
    return pdfsignEvent(event);
  }

  const findPdfsignRequest = db.query<{ fingerprint: string; event_id: string }, [string, string]>(
    'SELECT fingerprint, event_id FROM pdfsign_create_requests WHERE actor = ? AND key = ?',
  );
  const savePdfsignRequest = db.query('INSERT INTO pdfsign_create_requests VALUES (?, ?, ?, ?)');

  const create = db.transaction((
    input: ReturnType<typeof parseEvent>, key: string | null, calendar = SHARED, actor?: string, fingerprint?: string,
  ) => {
    if (calendar !== SHARED && !findStoredCalendar.get(calendar)) throw new HttpError(404, 'Calendar not found.');
    if (key && actor) {
      const previous = findPdfsignRequest.get(actor, key);
      if (previous) {
        if (previous.fingerprint !== fingerprint) {
          throw new HttpError(409, 'This idempotency key already belongs to another request.', 'idempotency_conflict');
        }
        return { event: get(previous.event_id), replay: true };
      }
    } else if (key) {
      const previous = findRequest.get(calendar, key);
      if (previous) {
        const previousInput = parseEvent(JSON.parse(previous.request));
        if (JSON.stringify(previousInput) !== JSON.stringify(input)) {
          throw new HttpError(409, 'This Idempotency-Key was already used for a different event.');
        }
        return { event: { status: 'scheduled', ...JSON.parse(previous.response) } as CalendarEvent, replay: true };
      }
    }
    const id = crypto.randomUUID();
    const now = new Date().toISOString();
    insert.run(id, input.title, input.description, input.location, input.starts_at, input.ends_at,
      Number(input.all_day), input.status, now, now, calendar);
    const event = get(id, calendar);
    if (key && actor) savePdfsignRequest.run(actor, key, fingerprint!, id);
    else if (key) saveRequest.run(calendar, key, JSON.stringify(input), JSON.stringify(event));
    recordChange('event.created', event, calendar);
    return { event, replay: false };
  });

  const edit = db.transaction((
    id: string, calendar: string, raw: unknown, partial: boolean, expected: string | null, pdfsign = false,
  ) => {
    const current = get(id, calendar);
    if (pdfsign && expected !== `"${current.revision}"`) {
      throw new HttpError(409, 'This event was updated. Reload the event and try again.', 'stale_revision');
    }
    requireRevision(current, expected);
    const input = parseEvent(raw, partial ? current : pdfsign ? undefined : { status: current.status });
    const fields = Object.keys(input) as Array<keyof EventInput>;
    if (!pdfsign && fields.every((name) => input[name] === current[name])) return current;
    update.run(input.title, input.description, input.location, input.starts_at, input.ends_at,
      Number(input.all_day), input.status, current.revision + 1, new Date().toISOString(), id);
    const event = get(id, calendar);
    recordChange('event.updated', event, calendar);
    return event;
  });

  const erase = db.transaction((id: string, calendar: string, expected: string | null) => {
    const current = get(id, calendar);
    requireRevision(current, expected);
    const event = { ...current, revision: current.revision + 1, updated_at: new Date().toISOString() };
    remove.run(event.updated_at, event.updated_at, event.revision, id);
    recordChange('event.deleted', event, calendar);
  });

  const ownCalendars = db.query<OwnCalendar, [string, string]>(
    'SELECT id, name, created_at FROM calendars WHERE owner = ? AND owner_issuer = ? AND is_shared = 0 ORDER BY created_at, id',
  );
  const visibleCalendars = db.query<StoredCalendar, [string, string]>(
    'SELECT * FROM calendars WHERE (owner = ? AND owner_issuer = ?) OR is_shared = 1 ORDER BY is_shared DESC, created_at, id',
  );
  const allCalendars = db.query<StoredCalendar, []>('SELECT * FROM calendars ORDER BY is_shared DESC, created_at, id');
  const revokeCalendarToken = db.query('DELETE FROM calendar_api_tokens WHERE calendar_id = ?');
  const insertCalendar = db.query('INSERT INTO calendars (id, owner, name, created_at, is_shared, owner_issuer) VALUES (?, ?, ?, ?, ?, ?)');

  const createCalendar = db.transaction((owner: string, name: string, shared = false, ownerIssuer = issuer) => {
    if (!shared && ownCalendars.all(owner, ownerIssuer).length >= MAX_CALENDARS) {
      throw new HttpError(409, `You can have up to ${MAX_CALENDARS} calendars.`);
    }
    const calendar: StoredCalendar = {
      id: crypto.randomUUID(), name, owner, owner_issuer: ownerIssuer, created_at: new Date().toISOString(), is_shared: shared ? 1 : 0,
    };
    insertCalendar.run(calendar.id, calendar.owner, calendar.name, calendar.created_at, calendar.is_shared, calendar.owner_issuer);
    return calendar;
  });

  const deleteCalendar = db.transaction((id: string) => {
    if (!findStoredCalendar.get(id)) throw new HttpError(404, 'Calendar not found.');
    db.query('DELETE FROM events WHERE calendar_id = ?').run(id);
    db.query('DELETE FROM calendar_create_requests WHERE calendar_id = ?').run(id);
    revokeCalendarToken.run(id);
    db.query('DELETE FROM calendar_feed_tokens WHERE calendar_id = ?').run(id);
    db.query('DELETE FROM calendars WHERE id = ?').run(id);
  });

  /** Records a sign-in. A user's first sign-in creates their first personal calendar. */
  const recordLogin = db.transaction((sub: string, name: string, userIssuer = issuer) => {
    const now = new Date().toISOString();
    const first = db.query(`
      INSERT INTO calendar_users (sub, name, first_login_at, last_login_at, issuer) VALUES (?1, ?2, ?3, ?3, ?4)
      ON CONFLICT (issuer, sub) DO NOTHING
    `).run(sub, name, now, userIssuer).changes > 0;
    if (!first) db.query('UPDATE calendar_users SET name = ?, last_login_at = ? WHERE sub = ? AND issuer = ?').run(name, now, sub, userIssuer);
    else if (ownCalendars.all(sub, userIssuer).length === 0) createCalendar(sub, 'Personal', false, userIssuer);
  });

  const respond = db.transaction((id: string, user: string, response: Rsvp) => {
    const event = getDetail(id);
    if (event.phase !== 'upcoming' && event.phase !== 'ongoing') {
      throw new HttpError(409, 'RSVPs are closed for this event.', 'rsvp_closed');
    }
    db.query(`
      INSERT INTO event_rsvps (event_id, user_id, response) VALUES (?, ?, ?)
      ON CONFLICT (event_id, user_id) DO UPDATE SET response = excluded.response
    `).run(id, user, response);
    return getDetail(id, user);
  });

  return {
    list(calendar = SHARED, range?: EventRange) {
      if (!range?.from && !range?.to) return list.all(calendar).map(publicEvent);
      const upper = range.to ?? '9999-12-31T23:59:59.999Z';
      // All-day dates sort before timestamps on the same UTC date. Strip midnight
      // from the exclusive upper bound so events starting exactly there are excluded.
      const allDayUpper = upper.endsWith('T00:00:00.000Z') ? upper.slice(0, 10) : upper;
      return [
        ...ranged.all(calendar, 0, range.from ?? '', upper),
        ...ranged.all(calendar, 1, range.from?.slice(0, 10) ?? '', allDayUpper),
      ].sort((a, b) => a.starts_at.localeCompare(b.starts_at) || a.id.localeCompare(b.id)).map(publicEvent);
    },
    get,
    /** The calendar an event belongs to, or undefined when there is no such event. */
    calendarOf: (id: string) => findCalendar.get(id)?.calendar_id,
    create: create.immediate,
    edit: edit.immediate,
    erase: erase.immediate,
    ownCalendars: (owner: string) => ownCalendars.all(owner, issuer),
    visibleCalendars: (owner: string) => visibleCalendars.all(owner, issuer),
    allCalendars: () => allCalendars.all(),
    findStoredCalendar: (id: string) => findStoredCalendar.get(id),
    findCalendarByToken: (hash: string) => db.query<{ calendar_id: string }, [string]>(
      'SELECT calendar_id FROM calendar_api_tokens WHERE token_hash = ?',
    ).get(hash)?.calendar_id,
    calendarTokenCreatedAt: (id: string) => db.query<{ created_at: string }, [string]>(
      'SELECT created_at FROM calendar_api_tokens WHERE calendar_id = ?',
    ).get(id)?.created_at ?? null,
    saveCalendarToken(id: string, hash: string, createdAt: string) {
      db.query(`
        INSERT INTO calendar_api_tokens (calendar_id, token_hash, created_at) VALUES (?, ?, ?)
        ON CONFLICT (calendar_id) DO UPDATE SET token_hash = excluded.token_hash, created_at = excluded.created_at
      `).run(id, hash, createdAt);
    },
    revokeCalendarToken: (id: string) => revokeCalendarToken.run(id),
    createCalendar: createCalendar.immediate,
    renameCalendar(id: string, name: string) {
      const renamed = db.query<StoredCalendar, [string, string]>('UPDATE calendars SET name = ? WHERE id = ? RETURNING *').get(name, id);
      if (!renamed) throw new HttpError(404, 'Calendar not found.');
      return renamed;
    },
    deleteCalendar: deleteCalendar.immediate,
    recordLogin: recordLogin.immediate,
    saveSession: (hash: string, session: UiSession) => {
      db.query('DELETE FROM ui_sessions WHERE expires_at < ?').run(Date.now());
      db.query('INSERT INTO ui_sessions (token_hash, sub, name, shared_editor, expires_at, issuer) VALUES (?, ?, ?, ?, ?, ?)')
        .run(hash, session.sub, session.name, Number(session.shared_editor), session.expires_at, session.issuer);
    },
    findSession(hash: string): UiSession | undefined {
      const row = db.query<Omit<UiSession, 'shared_editor'> & { shared_editor: number }, [string, number]>(
        'SELECT issuer, sub, name, shared_editor, expires_at FROM ui_sessions WHERE token_hash = ? AND expires_at > ?',
      ).get(hash, Date.now());
      return row ? { ...row, shared_editor: Boolean(row.shared_editor) } : undefined;
    },
    deleteSession: (hash: string) => db.query('DELETE FROM ui_sessions WHERE token_hash = ?').run(hash),
    getDetail,
    page(phase: string | null, limit: number, offset: number) {
      const rows = db.query<EventDetail, [string | null, number, number]>(`
        SELECT *, NULL AS my_rsvp FROM event_details
        WHERE calendar_id = '${SHARED}' AND deleted_at IS NULL AND (?1 IS NULL OR phase = ?1)
        ORDER BY CASE WHEN phase IN ('upcoming', 'ongoing') THEN 0 ELSE 1 END,
          CASE WHEN phase IN ('upcoming', 'ongoing') THEN starts_at END, starts_at DESC, id LIMIT ?2 OFFSET ?3
      `).all(phase, limit + 1, offset);
      return { events: rows.slice(0, limit).map(pdfsignEvent), next_offset: rows.length > limit ? offset + limit : null };
    },
    respond: respond.immediate,
    findCredential: (hash: string) => db.query<{ id: string; scope: Scope }, [string]>(
      'SELECT id, scope FROM event_credentials WHERE token_hash = ?',
    ).get(hash),
    listCredentials: () => db.query('SELECT id, name, scope, created_at FROM event_credentials ORDER BY created_at DESC, id').all(),
    saveCredential: (id: string, name: string, scope: Scope, hash: string, createdAt: string, createdBy: string) =>
      db.query('INSERT INTO event_credentials VALUES (?, ?, ?, ?, ?, ?)').run(id, name, scope, hash, createdAt, createdBy),
    revokeCredential: (id: string) => db.query('DELETE FROM event_credentials WHERE id = ?').run(id).changes,
    renderFeed(name: string, { calendar: calendarId = SHARED, pdfsign = false, publicUrl }: {
      calendar?: string; pdfsign?: boolean; publicUrl?: string;
    } = {}) {
      // ical-generator adds the leading '-' of the PRODID. ttl suggests an hourly refresh to clients that honor it.
      const calendar = ical({ name, prodId: pdfsign ? '//pdfsign//Events//EN' : '//DIY Calendar//Calendar//EN', ttl: 60 * 60 });
      const retainedSince = new Date(Date.now() - 90 * 86_400_000).toISOString();
      for (const row of feed.all(calendarId, Number(pdfsign), retainedSince)) {
        calendar.createEvent({
          id: `${row.id}@${pdfsign ? 'pdfsign' : 'diy-calendar'}`,
          start: new Date(row.starts_at),
          end: new Date(row.ends_at),
          allDay: Boolean(row.all_day),
          summary: row.title,
          description: row.description || undefined,
          location: row.location || undefined,
          stamp: new Date(row.updated_at),
          lastModified: new Date(row.updated_at),
          sequence: row.revision,
          status: row.status === 'cancelled' ? ICalEventStatus.CANCELLED : ICalEventStatus.CONFIRMED,
          url: pdfsign && publicUrl ? `${publicUrl}/?calendar=shared&event=${row.id}` : undefined,
        });
      }
      return calendar.toString();
    },
    nextDelivery: (now: number) => nextDelivery.get(now),
    delivered: (id: string) => delivered.run(id),
    retry: (id: string, attempts: number, when: number | null) => retry.run(attempts, when, when === null ? Date.now() : null, id),
    pruneDeliveries(now = Date.now()) {
      db.query('DELETE FROM webhook_outbox WHERE next_attempt IS NULL AND failed_at < ?').run(now - 30 * 86_400_000);
      db.exec(`DELETE FROM webhook_outbox WHERE next_attempt IS NULL AND id IN
        (SELECT id FROM webhook_outbox WHERE next_attempt IS NULL ORDER BY failed_at DESC, rowid DESC LIMIT -1 OFFSET 1000)`);
    },
    calendarFeedCreatedAt: (id: string) => db.query<{ created_at: string }, [string]>(
      'SELECT created_at FROM calendar_feed_tokens WHERE calendar_id = ?').get(id)?.created_at ?? null,
    rotateCalendarFeed(id: string) {
      const token = randomBytes(32).toString('base64url');
      const created_at = new Date().toISOString();
      db.query(`INSERT INTO calendar_feed_tokens VALUES (?, ?, ?) ON CONFLICT (calendar_id)
        DO UPDATE SET token_hash = excluded.token_hash, created_at = excluded.created_at`)
        .run(id, createHash('sha256').update(token).digest('hex'), created_at);
      return { token, created_at };
    },
    revokeCalendarFeed: (id: string) => db.query('DELETE FROM calendar_feed_tokens WHERE calendar_id = ?').run(id),
    validCalendarFeed(id: string, token: string) {
      const row = db.query<{ token_hash: string }, [string]>('SELECT token_hash FROM calendar_feed_tokens WHERE calendar_id = ?').get(id);
      const expected = row ? Buffer.from(row.token_hash, 'hex') : Buffer.alloc(32);
      return timingSafeEqual(createHash('sha256').update(token).digest(), expected) && Boolean(row);
    },
    feedEtag(name: string, calendar = SHARED, pdfsign = false, publicUrl?: string) {
      const since = new Date(Date.now() - 90 * 86_400_000).toISOString();
      const stats = db.query(`SELECT count(*) AS n, sum(revision) AS revisions, max(updated_at) AS updated
        FROM events WHERE calendar_id = ?1 AND deleted_at IS NULL AND (?3 = 0 OR ends_at >= ?2)`).get(calendar, since, Number(pdfsign));
      return 'W/"' + createHash('sha256').update(JSON.stringify([name, calendar, pdfsign, publicUrl, stats])).digest('hex') + '"';
    },
    snapshot(path: string) {
      db.query('VACUUM INTO ?').run(path);
      scrubSnapshot(path);
    },
    close: () => db.close(),
  };
}

export type CalendarStore = ReturnType<typeof openCalendar>;

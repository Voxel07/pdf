import { expect, test } from 'bun:test';
import { Database } from 'bun:sqlite';
import { createHash, createHmac } from 'node:crypto';
import { mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { createAuth } from './auth';
import { openCalendar, parseEvent, parseEventRange } from './events';
import { createCalendarServer } from './index';
import { groupEventsByDay, eventsOnDay } from '../src/lib/dates';

const input = (title: string, start = '2027-05-01', end = '2027-05-02') => parseEvent({
  title, starts_at: start, ends_at: end, all_day: !start.includes('T'),
});

function fixture() {
  const dir = mkdtempSync(join(tmpdir(), 'calendar-security-'));
  const filename = join(dir, 'calendar.sqlite');
  writeFileSync(join(dir, 'index.html'), '<!doctype html><title>Calendar</title>');
  const config = { adminToken: 'admin-secret', feedToken: 'shared-secret', pdfsignToken: 'pdfsign-secret', name: 'Team' };
  const app = createCalendarServer(config, filename, dir, 0, '127.0.0.1');
  const call = (path: string, init?: RequestInit) => fetch(new URL(path, app.server.url), init);
  const api = (path: string, init: RequestInit = {}) => {
    const headers = new Headers(init.headers);
    headers.set('Authorization', 'Bearer ' + config.adminToken);
    if (init.body) headers.set('Content-Type', 'application/json');
    return call('/api/v1' + path, { ...init, headers });
  };
  return { dir, filename, config, app, call, api, async close() {
    await app.stop(); rmSync(dir, { recursive: true, force: true });
  } };
}

test('feed secrets are independent, hash-only, rotatable, revocable and retained across restart', async () => {
  const f = fixture();
  try {
    const calendar = await (await f.api('/calendars', { method: 'POST', body: JSON.stringify({ name: 'Extra' }) })).json();
    const path = `/calendars/${calendar.id}/feed`;
    expect(await (await f.api(path)).json()).toEqual({ created_at: null, feed_url: '' });
    const issued = await f.api(path, { method: 'POST' });
    expect(issued.status).toBe(201);
    const { feed_url } = await issued.json();
    const secret = feed_url.split('/').pop().replace('.ics', '');
    expect(secret).toMatch(/^[A-Za-z0-9_-]{43}$/);
    const oldDerived = createHmac('sha256', f.config.feedToken).update('calendar:' + calendar.id).digest('base64url');
    expect(secret).not.toBe(oldDerived);
    expect((await f.call(`/feeds/${calendar.id}/${oldDerived}.ics`)).status).toBe(404);
    expect((await f.call(feed_url)).status).toBe(200);
    const db = new Database(f.filename);
    try {
      const row = db.query('SELECT * FROM calendar_feed_tokens').get();
      expect(row).toMatchObject({ calendar_id: calendar.id, token_hash: createHash('sha256').update(secret).digest('hex') });
      expect(JSON.stringify(row)).not.toContain(secret);
    } finally { db.close(); }
    expect((await (await f.api('/calendars')).json()).calendars.find((c: { id: string }) => c.id === calendar.id).feed_url).toBe('');
    // Opening a second store does not recreate or invalidate a saved feed.
    const reopened = openCalendar(f.filename, false);
    expect(reopened.validCalendarFeed(calendar.id, secret)).toBe(true);
    reopened.close();
    const rotated = await (await f.api(path, { method: 'POST' })).json();
    expect(rotated.feed_url).not.toBe(feed_url);
    expect((await f.call(feed_url)).status).toBe(404);
    expect((await f.call(rotated.feed_url)).status).toBe(200);
    const beforeRename = await f.call(rotated.feed_url);
    await f.api('/calendars/' + calendar.id, { method: 'PATCH', body: JSON.stringify({ name: 'Renamed' }) });
    const afterRename = await f.call(rotated.feed_url, { headers: { 'If-None-Match': beforeRename.headers.get('ETag')! } });
    expect(afterRename.status).toBe(200);
    expect(await afterRename.text()).toContain('Renamed');
    expect((await f.api(path, { method: 'DELETE' })).status).toBe(204);
    expect((await f.call(rotated.feed_url)).status).toBe(404);
    expect((await f.call(`/feeds/${f.config.feedToken}.ics`)).status).toBe(200);
    expect((await f.api('/calendars/shared/feed', { method: 'POST' })).status).toBe(400);
  } finally { await f.close(); }
});

test('listing supports bounded overlap ranges and rejects malformed or reversed bounds', async () => {
  const f = fixture();
  try {
    for (const event of [input('before', '2027-04-29', '2027-05-01'), input('span', '2027-04-30', '2027-05-04'),
      input('inside'), input('after', '2027-05-03', '2027-05-04'),
      input('timed', '2027-05-01T22:00:00-02:00', '2027-05-02T03:00:00Z')]) {
      expect((await f.api('/events', { method: 'POST', body: JSON.stringify(event) })).status).toBe(201);
    }
    const titles = async (q: string) => (await (await f.api('/events' + q)).json()).events.map((e: { title: string }) => e.title);
    expect(await titles('')).toHaveLength(5);
    expect(await titles('?from=2027-05-01&to=2027-05-03')).toEqual(['span', 'inside', 'timed']);
    expect(await titles('?from=2027-05-02T01:00:00Z&to=2027-05-02T02:00:00Z')).toEqual(['span', 'timed']);
    expect(await titles('?from=2027-05-04')).toEqual([]);
    expect(await titles('?to=2027-04-30')).toEqual(['before']);
    for (const query of ['from=nonsense', 'to=2027-02-30', 'from=2027-05-03&to=2027-05-01', 'from=2027-05-01&to=2027-05-01']) {
      expect((await f.api('/events?' + query)).status).toBe(400);
    }
  } finally { await f.close(); }
});

test('conditional private feeds detect creates, every revision, deletion and tombstone expiry', async () => {
  const f = fixture();
  const path = `/feeds/${f.config.feedToken}.ics`;
  const get = (etag?: string, method = 'GET') => f.call(path, { method, headers: etag ? { 'If-None-Match': etag } : undefined });
  try {
    const initial = await get();
    expect(initial.headers.get('Cache-Control')).toBe('private, no-cache');
    const initialTag = initial.headers.get('ETag')!;
    expect((await get(initialTag)).status).toBe(304);
    expect(await (await get(initialTag)).text()).toBe('');
    const first = await (await f.api('/events', { method: 'POST', body: JSON.stringify(input('first')) })).json();
    const second = await (await f.api('/events', { method: 'POST', body: JSON.stringify(input('second')) })).json();
    const modified = await get(initialTag);
    expect(modified.status).toBe(200);
    const tag = modified.headers.get('ETag')!;
    const head = await get(undefined, 'HEAD');
    expect(head.headers.get('ETag')).toBe(tag);
    expect(await head.text()).toBe('');
    expect((await get('"unrelated", ' + tag.replace('W/', ''))).status).toBe(304);
    expect((await get('*')).status).toBe(304);
    await f.api('/events/' + first.id, { method: 'PATCH', body: JSON.stringify({ title: 'renamed' }) });
    const editedTag = (await get()).headers.get('ETag')!;
    expect(editedTag).not.toBe(tag);
    // Updating a different event to the same maximum revision must still invalidate the feed.
    await f.api('/events/' + second.id, { method: 'PATCH', body: JSON.stringify({ title: 'second edit' }) });
    const secondTag = (await get()).headers.get('ETag')!;
    expect(secondTag).not.toBe(editedTag);
    await f.api('/events/' + first.id, { method: 'DELETE' });
    const deleted = await get(secondTag);
    expect(deleted.status).toBe(200);
    expect(await deleted.text()).toContain('STATUS:CANCELLED');
    const deletedTag = deleted.headers.get('ETag')!;
    const db = new Database(f.filename);
    db.query('UPDATE events SET deleted_at = ? WHERE id = ?').run('2000-01-01T00:00:00.000Z', first.id);
    db.close();
    expect((await get(deletedTag)).status).toBe(200);
  } finally { await f.close(); }
});

test('all HTTP responses include framing, MIME and referrer protection', async () => {
  const f = fixture();
  try {
    for (const path of ['/', '/api/v1/session', '/unknown', '/auth/login', `/feeds/${f.config.feedToken}.ics`]) {
      const response = await f.call(path);
      expect(response.headers.get('X-Frame-Options')).toBe('DENY');
      expect(response.headers.get('X-Content-Type-Options')).toBe('nosniff');
      expect(response.headers.get('Referrer-Policy')).toBe('no-referrer');
      expect(response.headers.get('Content-Security-Policy')).toContain("frame-ancestors 'none'");
    }
  } finally { await f.close(); }
});

test('issuer migration attributes legacy identities once and isolates matching subjects', () => {
  const dir = mkdtempSync(join(tmpdir(), 'calendar-issuer-'));
  const filename = join(dir, 'calendar.sqlite');
  const calendarId = crypto.randomUUID();
  try {
    const legacy = new Database(filename);
    legacy.exec(`CREATE TABLE calendars (id TEXT PRIMARY KEY, owner TEXT NOT NULL, name TEXT NOT NULL, created_at TEXT NOT NULL);
      CREATE TABLE calendar_users (sub TEXT PRIMARY KEY, name TEXT NOT NULL, first_login_at TEXT NOT NULL, last_login_at TEXT NOT NULL);
      CREATE TABLE ui_sessions (token_hash TEXT PRIMARY KEY, sub TEXT NOT NULL, name TEXT NOT NULL, shared_editor INTEGER NOT NULL, expires_at INTEGER NOT NULL);`);
    legacy.query('INSERT INTO calendars VALUES (?, ?, ?, ?)').run(calendarId, 'same-sub', 'Legacy personal', '2026-01-01');
    legacy.query('INSERT INTO calendar_users VALUES (?, ?, ?, ?)').run('same-sub', 'Original owner', '2026-01-01', '2026-01-01');
    legacy.query('INSERT INTO ui_sessions VALUES (?, ?, ?, ?, ?)').run('session-hash', 'same-sub', 'Original owner', 1, Date.now() + 60_000);
    legacy.close();
    const issuerA = 'https://auth.example/a/';
    const issuerB = 'https://auth.example/b/';
    const original = openCalendar(filename, false, issuerA);
    expect(original.ownCalendars('same-sub').map((c) => c.id)).toEqual([calendarId]);
    expect(original.findSession('session-hash')?.issuer).toBe(issuerA);
    original.close();
    const switched = openCalendar(filename, false, issuerB);
    expect(switched.ownCalendars('same-sub')).toEqual([]);
    switched.recordLogin('same-sub', 'Different owner');
    expect(switched.ownCalendars('same-sub')).toHaveLength(1);
    expect(switched.ownCalendars('same-sub')[0].id).not.toBe(calendarId);
    expect(switched.findStoredCalendar(calendarId)?.owner_issuer).toBe(issuerA);
    // A real session cookie for A is rejected while provider B (or no provider) is configured.
    const raw = 'old-session';
    switched.saveSession(createHash('sha256').update(raw).digest('hex'), {
      issuer: issuerA, sub: 'same-sub', name: 'Owner', shared_editor: true, expires_at: Date.now() + 60_000,
    });
    const request = new Request('https://calendar.example/', { headers: { Cookie: 'calendar_session=' + raw } });
    const config = (issuer: string) => ({ issuer, clientId: 'client', clientSecret: 'secret', scopes: 'openid' });
    expect(createAuth(config(issuerB), 'https://calendar.example', switched).user(request)).toBeUndefined();
    expect(createAuth(undefined, 'https://calendar.example', switched).user(request)).toBeUndefined();
    expect(createAuth(config(issuerA), 'https://calendar.example', switched).user(request)?.sub).toBe('same-sub');
    switched.close();
    const again = openCalendar(filename, false, issuerA);
    expect(again.ownCalendars('same-sub').map((c) => c.id)).toEqual([calendarId]);
    again.close();
  } finally { rmSync(dir, { recursive: true, force: true }); }
});

test('dead webhook retention preserves pending deliveries and caps recent failures', () => {
  const dir = mkdtempSync(join(tmpdir(), 'calendar-retention-'));
  const filename = join(dir, 'calendar.sqlite');
  const store = openCalendar(filename, true);
  const db = new Database(filename);
  try {
    const now = Date.now();
    const insert = db.query('INSERT INTO webhook_outbox (id, type, body, next_attempt, failed_at) VALUES (?, ?, ?, ?, ?)');
    insert.run('old-dead', 'event.created', '{}', null, now - 31 * 86_400_000);
    insert.run('pending', 'event.created', '{}', now - 60_000, null);
    db.transaction(() => {
      for (let i = 0; i < 1010; i++) insert.run('dead-' + i, 'event.created', '{}', null, now - i);
    })();
    store.pruneDeliveries(now);
    expect(db.query('SELECT count(*) AS n FROM webhook_outbox WHERE next_attempt IS NULL').get()).toEqual({ n: 1000 });
    expect(db.query("SELECT id FROM webhook_outbox WHERE id = 'old-dead'").get()).toBeNull();
    expect(store.nextDelivery(now)?.id).toBe('pending');
    store.retry('pending', 8, null);
    expect(db.query("SELECT failed_at FROM webhook_outbox WHERE id = 'pending'").get()).toMatchObject({ failed_at: expect.any(Number) });
  } finally { db.close(); store.close(); rmSync(dir, { recursive: true, force: true }); }
});

test('HTTP backup runs in a child process and scrubs credentials while retaining events', async () => {
  const f = fixture();
  try {
    const store = openCalendar(f.filename, false, 'https://issuer.example/');
    store.recordLogin('owner', 'Owner');
    const calendar = store.ownCalendars('owner')[0];
    store.rotateCalendarFeed(calendar.id);
    store.saveCalendarToken(calendar.id, 'hash', new Date().toISOString());
    store.saveSession('hash', { issuer: 'https://issuer.example/', sub: 'owner', name: 'Owner', shared_editor: false, expires_at: Date.now() + 60_000 });
    store.create(input('retained'), null);
    store.close();
    const response = await f.call('/internal/pdfsign/backup', { headers: { Authorization: 'Bearer ' + f.config.pdfsignToken } });
    expect(response.status).toBe(200);
    const copyFile = join(f.dir, 'backup.sqlite');
    await Bun.write(copyFile, response);
    const copy = new Database(copyFile);
    try {
      for (const table of ['ui_sessions', 'oidc_logins', 'calendar_api_tokens', 'calendar_feed_tokens']) {
        expect(copy.query(`SELECT count(*) AS n FROM ${table}`).get()).toEqual({ n: 0 });
      }
      expect(copy.query('SELECT title FROM events').get()).toEqual({ title: 'retained' });
      expect(copy.query('PRAGMA integrity_check').get()).toEqual({ integrity_check: 'ok' });
    } finally { copy.close(); }
    expect((await f.call('/health')).status).toBe(200);
  } finally { await f.close(); }
});

test('precomputed day groups preserve all-day and local-time overlap behavior', () => {
  const store = openCalendar(':memory:', false);
  try {
    const events = [input('multi', '2027-05-01', '2027-05-04'), input('short'),
      input('timed', '2027-05-01T23:00:00Z', '2027-05-02T00:00:00Z')].map((e) => store.create(e, null).event);
    const days = ['2027-04-30', '2027-05-01', '2027-05-02', '2027-05-03', '2027-05-04'];
    const grouped = groupEventsByDay(events, days);
    for (const day of days) expect(grouped.get(day)).toEqual(eventsOnDay(events, day));
    expect(parseEventRange(new URLSearchParams('from=2027-05-01'))).toEqual({ from: '2027-05-01T00:00:00.000Z' });
  } finally { store.close(); }
});

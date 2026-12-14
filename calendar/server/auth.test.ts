import { afterAll, beforeAll, expect, test } from 'bun:test';
import { createHash } from 'node:crypto';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { createCalendarServer } from './index';
import { createAuth } from './auth';
import { openCalendar } from './events';

// A minimal OpenID provider: /authorize is skipped by the test, which calls the callback itself.
const grants = new Map<string, { nonce: string; challenge: string; user: Record<string, unknown> }>();
const provider = Bun.serve({
  port: 0,
  hostname: '127.0.0.1',
  async fetch(request): Promise<Response> {
    const url = new URL(request.url);
    const issuer: string = `${provider.url.origin}/o/calendar/`;
    if (url.pathname === '/o/calendar/.well-known/openid-configuration') {
      return Response.json({
        issuer,
        authorization_endpoint: `${provider.url.origin}/o/authorize`,
        token_endpoint: `${provider.url.origin}/o/token`,
        userinfo_endpoint: `${provider.url.origin}/o/userinfo`,
        end_session_endpoint: `${provider.url.origin}/o/end-session`,
      });
    }
    if (url.pathname === '/o/token' && request.method === 'POST') {
      if (request.headers.get('Authorization') !== 'Basic ' + btoa('calendar-client:client-secret')) {
        return Response.json({ error: 'invalid_client' }, { status: 401 });
      }
      const form = new URLSearchParams(await request.text());
      const grant = grants.get(form.get('code') ?? '');
      const verifier = form.get('code_verifier') ?? '';
      if (!grant || createHash('sha256').update(verifier).digest('base64url') !== grant.challenge) {
        return Response.json({ error: 'invalid_grant' }, { status: 400 });
      }
      const part = (value: object) => Buffer.from(JSON.stringify(value)).toString('base64url');
      const idToken = [part({ alg: 'RS256' }), part({
        iss: issuer, aud: 'calendar-client', sub: grant.user.sub, nonce: grant.nonce, exp: Math.floor(Date.now() / 1000) + 300,
      }), 'signature'].join('.');
      return Response.json({ access_token: 'access:' + form.get('code'), id_token: idToken, token_type: 'Bearer' });
    }
    if (url.pathname === '/o/userinfo') {
      const code = request.headers.get('Authorization')?.replace('Bearer access:', '') ?? '';
      const grant = grants.get(code);
      return grant ? Response.json(grant.user) : Response.json({ error: 'invalid_token' }, { status: 401 });
    }
    return new Response('not found', { status: 404 });
  },
});

let dir: string;
let app: ReturnType<typeof createCalendarServer>;
const feedToken = 'test-feed-token';
const adminToken = 'test-admin-token';

beforeAll(() => {
  dir = mkdtempSync(join(tmpdir(), 'diy-calendar-auth-'));
  app = createCalendarServer({
    adminToken,
    feedToken,
    name: 'Team',
    publicUrl: 'http://127.0.0.1:1',
    oidc: {
      issuer: `${provider.url.origin}/o/calendar/`,
      clientId: 'calendar-client',
      clientSecret: 'client-secret',
      scopes: 'openid profile email',
      group: 'calendar-users',
      adminGroup: 'calendar-admins',
    },
  }, join(dir, 'calendar.sqlite'), dir, 0, '127.0.0.1');
});

afterAll(async () => {
  await app.stop();
  await provider.stop();
  rmSync(dir, { recursive: true, force: true });
});

const at = (path: string) => new URL(path, app.server.url);

async function signIn(user: Record<string, unknown>) {
  const login = await fetch(at('/auth/login'), { redirect: 'manual' });
  expect(login.status).toBe(302);
  const authorize = new URL(login.headers.get('Location')!);
  expect(authorize.pathname).toBe('/o/authorize');
  expect(authorize.searchParams.get('code_challenge_method')).toBe('S256');
  const state = authorize.searchParams.get('state')!;
  const stateCookie = login.headers.get('Set-Cookie')!.split(';')[0];
  const code = crypto.randomUUID();
  grants.set(code, { nonce: authorize.searchParams.get('nonce')!, challenge: authorize.searchParams.get('code_challenge')!, user });
  return fetch(at(`/auth/callback?code=${code}&state=${state}`), { redirect: 'manual', headers: { Cookie: stateCookie } });
}

async function session(user: Record<string, unknown>) {
  const callback = await signIn(user);
  expect(callback.status).toBe(303);
  const cookie = callback.headers.getSetCookie().find((value) => value.startsWith('calendar_session='))!.split(';')[0];
  const api = (path: string, init: RequestInit = {}) => {
    const headers = new Headers(init.headers);
    headers.set('Cookie', cookie);
    if (init.body) headers.set('Content-Type', 'application/json');
    return fetch(at('/api/v1' + path), { ...init, headers });
  };
  return Object.assign(api, { cookie });
}

const event = (title: string) => JSON.stringify({ title, starts_at: '2027-05-03', ends_at: '2027-05-06', all_day: true });

function bearer(token: string) {
  return (path: string, init: RequestInit = {}) => {
    const headers = new Headers(init.headers);
    headers.set('Authorization', 'Bearer ' + token);
    if (init.body) headers.set('Content-Type', 'application/json');
    return fetch(at('/api/v1' + path), { ...init, headers });
  };
}

test('signing in requires the configured group and a callback from the same browser', async () => {
  expect((await fetch(at('/api/v1/session'))).status).toBe(401);
  expect(await (await fetch(at('/api/v1/session'))).json()).toMatchObject({ sign_in: true });
  const outsider = await signIn({ sub: 'outsider', name: 'Outsider', groups: ['other'] });
  expect(outsider.status).toBe(403);
  expect(outsider.headers.getSetCookie().some((value) => value.startsWith('calendar_session='))).toBe(false);

  const login = await fetch(at('/auth/login'), { redirect: 'manual' });
  const state = new URL(login.headers.get('Location')!).searchParams.get('state');
  const stolen = await fetch(at(`/auth/callback?code=x&state=${state}`), { redirect: 'manual' });
  expect(stolen.status).toBe(400);
});

test('each user has their own calendars and the shared calendar follows the admin group', async () => {
  const alice = await session({ sub: 'alice', name: 'Alice', groups: ['calendar-users', 'calendar-admins'] });
  const bob = await session({ sub: 'bob', preferred_username: 'bob', groups: ['calendar-users'] });

  const aliceSession = await (await alice('/session')).json();
  expect(aliceSession.user).toEqual({ name: 'Alice', shared_editor: true });
  expect(aliceSession.calendars.map((c: { name: string }) => c.name)).toEqual(['Team', 'Personal']);
  const bobSession = await (await bob('/session')).json();
  expect(bobSession.calendars[0]).toMatchObject({ id: 'shared', writable: false });
  const alicePersonal = aliceSession.calendars[1].id;
  const bobPersonal = bobSession.calendars[1].id;

  // Other browser users cannot access personal events. The instance admin token can.
  const created = await alice(`/events?calendar=${alicePersonal}`, { method: 'POST', body: event('Holiday') });
  expect(created.status).toBe(201);
  const { id } = await created.json();
  expect((await (await alice(`/events?calendar=${alicePersonal}`)).json()).events).toHaveLength(1);
  expect((await (await alice('/events?calendar=shared')).json()).events).toHaveLength(0);
  expect((await bob(`/events?calendar=${alicePersonal}`)).status).toBe(404);
  expect((await bob('/events/' + id)).status).toBe(404);
  expect((await bob('/events/' + id, { method: 'DELETE' })).status).toBe(404);
  const admin = { Authorization: 'Bearer ' + adminToken };
  expect((await fetch(at('/api/v1/events/' + id), { headers: admin })).status).toBe(200);
  expect((await (await fetch(at('/api/v1/events'), { headers: admin })).json()).events).toHaveLength(0);

  // Bob can read the shared calendar but only an admin-group member can write to it.
  expect((await bob('/events?calendar=shared', { method: 'POST', body: event('Party') })).status).toBe(403);
  const shared = await alice('/events?calendar=shared', { method: 'POST', body: event('Party') });
  expect(shared.status).toBe(201);
  expect((await (await bob('/events?calendar=shared')).json()).events).toHaveLength(1);
  expect((await (await fetch(at('/api/v1/events'), { headers: admin })).json()).events).toHaveLength(1);
  expect((await bob(`/events?calendar=${bobPersonal}`, { method: 'POST', body: event('Dentist') })).status).toBe(201);

  // Other sites cannot use the session cookie to write.
  const crossSite = await alice(`/events?calendar=${alicePersonal}`, {
    method: 'POST', body: event('Forged'), headers: { 'Sec-Fetch-Site': 'cross-site' },
  });
  expect(crossSite.status).toBe(403);

  // Each calendar has its own feed, which stops working once the calendar is deleted.
  const feedUrl = new URL((await (await alice(`/calendars/${alicePersonal}/feed`, { method: 'POST' })).json()).feed_url);
  const feed = await fetch(at(feedUrl.pathname));
  expect(feed.status).toBe(200);
  expect(await feed.text()).toContain('SUMMARY:Holiday');
  expect((await fetch(at(feedUrl.pathname.replace(/[^/]{5}\.ics$/, 'xxxxx.ics')))).status).toBe(404);
  expect(await (await fetch(at(`/feeds/${feedToken}.ics`))).text()).not.toContain('Holiday');

  const work = await alice('/calendars', { method: 'POST', body: JSON.stringify({ name: 'Work' }) });
  expect(work.status).toBe(201);
  const workId = (await work.json()).id;
  expect((await bob('/calendars/' + workId, { method: 'PATCH', body: JSON.stringify({ name: 'Mine' }) })).status).toBe(404);
  expect(await (await alice('/calendars/' + workId, { method: 'PATCH', body: JSON.stringify({ name: 'Office' }) })).json())
    .toMatchObject({ name: 'Office', personal: true });
  expect((await alice('/calendars/' + alicePersonal, { method: 'DELETE' })).status).toBe(204);
  expect((await fetch(at(feedUrl.pathname))).status).toBe(404);
  expect((await alice('/events/' + id)).status).toBe(404);
  expect((await (await alice('/calendars')).json()).calendars.map((c: { name: string }) => c.name)).toEqual(['Team', 'Office']);

  // Signing in again keeps the calendars a user chose to delete deleted.
  const again = await session({ sub: 'alice', name: 'Alice', groups: ['calendar-users'] });
  const later = await (await again('/session')).json();
  expect(later.calendars.map((c: { name: string }) => c.name)).toEqual(['Team', 'Office']);
  expect(later.user.shared_editor).toBe(false);

  const logout = await fetch(at('/auth/logout'), { method: 'POST', redirect: 'manual', headers: { Cookie: alice.cookie } });
  expect(logout.status).toBe(303);
  expect(logout.headers.get('Location')).toContain('/o/end-session');
  expect((await alice('/session')).status).toBe(401);
  expect((await again('/session')).status).toBe(200);
});

test('shared editors manage additional calendars and signed-in readers can read feeds', async () => {
  const editor = await session({ sub: 'editor', name: 'Editor', groups: ['calendar-users', 'calendar-admins'] });
  const otherEditor = await session({ sub: 'other-editor', name: 'Other editor', groups: ['calendar-users', 'calendar-admins'] });
  const reader = await session({ sub: 'reader', name: 'Reader', groups: ['calendar-users'] });
  const create = { method: 'POST', body: JSON.stringify({ name: 'Operations', personal: false }) };

  expect((await reader('/calendars', create)).status).toBe(403);
  const response = await editor('/calendars', create);
  expect(response.status).toBe(201);
  const calendar = await response.json();
  expect(calendar).toMatchObject({ name: 'Operations', personal: false, writable: true });
  const path = '/calendars/' + calendar.id;
  const events = '/events?calendar=' + calendar.id;
  const feed = at(new URL((await (await editor(path + '/feed', { method: 'POST' })).json()).feed_url).pathname);
  expect((await reader(path + '/feed')).status).toBe(200);
  expect((await reader(path + '/feed', { method: 'POST' })).status).toBe(403);
  expect((await reader(path + '/feed', { method: 'DELETE' })).status).toBe(403);

  expect((await (await reader('/calendars')).json()).calendars).toContainEqual({ ...calendar, writable: false });
  expect((await reader(events, { method: 'POST', body: event('Denied') })).status).toBe(403);
  const rename = { method: 'PATCH', body: JSON.stringify({ name: 'Team operations' }) };
  expect((await reader(path, rename)).status).toBe(403);
  expect((await reader(path, { method: 'DELETE' })).status).toBe(403);
  expect(await (await otherEditor(path, rename)).json()).toMatchObject({ id: calendar.id, name: 'Team operations' });

  const added = await otherEditor(events, { method: 'POST', body: event('Operations meeting') });
  expect(added.status).toBe(201);
  const { id } = await added.json();
  expect((await (await reader(events)).json()).events).toEqual([expect.objectContaining({ id })]);
  expect(await (await fetch(feed)).text()).toContain('SUMMARY:Operations meeting');
  expect(await (await fetch(at(`/feeds/${feedToken}.ics`))).text()).not.toContain('Operations meeting');

  const admin = bearer(adminToken);
  expect((await admin(events)).status).toBe(200);
  expect((await admin(`/events/${id}`)).status).toBe(200);
  const adminCalendar = await admin('/calendars', create);
  expect(adminCalendar.status).toBe(201);
  const adminId = (await adminCalendar.json()).id;
  expect((await admin('/calendars/' + adminId, { method: 'DELETE' })).status).toBe(204);

  expect((await otherEditor(path, { method: 'DELETE' })).status).toBe(204);
  expect((await reader(events)).status).toBe(404);
  expect((await reader(`/events/${id}`)).status).toBe(404);
  expect((await fetch(feed)).status).toBe(404);
});

test('calendar API tokens have one calendar of access and can be rotated or revoked', async () => {
  const owner = await session({ sub: 'token-owner', name: 'Owner', groups: ['calendar-users'] });
  const editor = await session({ sub: 'token-editor', name: 'Editor', groups: ['calendar-users', 'calendar-admins'] });
  const admin = bearer(adminToken);
  const calendars = (await (await owner('/calendars')).json()).calendars;
  const personal = calendars.find((calendar: { personal: boolean }) => calendar.personal).id;
  const path = `/calendars/${personal}`;
  const tokenPath = path + '/token';
  const generate = { method: 'POST' };

  expect((await editor(tokenPath, generate)).status).toBe(404);
  expect((await editor(path + '/feed', generate)).status).toBe(404);
  expect((await owner('/calendars/shared/token', generate)).status).toBe(403);
  expect((await owner(tokenPath, { ...generate, headers: { 'Sec-Fetch-Site': 'cross-site' } })).status).toBe(403);
  const minted = await owner(tokenPath, generate);
  expect(minted.status).toBe(201);
  expect(minted.headers.get('Cache-Control')).toBe('no-store');
  const { token, created_at } = await minted.json();
  expect(token).toMatch(/^[A-Za-z0-9_-]{43}$/);
  expect(await (await owner(tokenPath)).json()).toEqual({ created_at });

  const scoped = bearer(token);
  expect(await (await scoped('/calendars')).json()).toEqual({
    calendars: [{ id: personal, name: 'Personal', personal: true, writable: true }],
  });
  expect((await scoped('/settings')).status).toBe(403);
  expect((await scoped(tokenPath, generate)).status).toBe(403);
  expect((await scoped(path + '/feed', generate)).status).toBe(403);
  expect((await scoped(path, { method: 'DELETE' })).status).toBe(403);
  expect((await scoped('/events?calendar=shared')).status).toBe(403);
  const created = await scoped('/events', { method: 'POST', body: event('Private meeting') });
  expect(created.status).toBe(201);
  const { id } = await created.json();
  const eventPath = `/events/${id}?calendar=${personal}`;
  expect((await scoped(eventPath, { method: 'PUT', body: event('Updated meeting') })).status).toBe(200);
  expect(await (await admin('/events?calendar=' + personal)).json()).toMatchObject({
    events: [{ title: 'Updated meeting', id }],
  });
  const foreign = await admin('/events', { method: 'POST', body: event('Shared meeting') });
  const foreignId = (await foreign.json()).id;
  expect((await scoped('/events/' + foreignId, { method: 'DELETE' })).status).toBe(404);

  const replacement = await admin(tokenPath, generate);
  expect(replacement.status).toBe(201);
  const replacementClient = bearer((await replacement.json()).token);
  expect((await scoped('/events')).status).toBe(401);
  expect((await replacementClient(eventPath, { method: 'DELETE' })).status).toBe(204);
  expect((await owner(tokenPath, { method: 'DELETE' })).status).toBe(204);
  expect((await replacementClient('/events')).status).toBe(401);

  const next = bearer((await (await owner(tokenPath, generate)).json()).token);
  expect((await owner(path, { method: 'DELETE' })).status).toBe(204);
  expect((await next('/events')).status).toBe(401);
  expect((await admin('/events/' + foreignId, { method: 'DELETE' })).status).toBe(204);
});

test('anonymous login requests consume no server-side capacity and cookies reject tampering and cross-browser state', async () => {
  const { Database } = await import('bun:sqlite');
  const { spyOn } = await import('bun:test');
  const db = new Database(join(dir, 'calendar.sqlite'));
  try {
    // More than the previous global pending-login cap, without completing any callback.
    for (let batch = 0; batch < 21; batch++) {
      const replies = await Promise.all(Array.from({ length: 50 }, () => fetch(at('/auth/login'), { redirect: 'manual' })));
      expect(replies.every((response) => response.status === 302)).toBe(true);
    }
    expect(db.query('SELECT count(*) AS n FROM oidc_logins').get()).toEqual({ n: 0 });
    const alice = await session({ sub: 'after-flood', name: 'Still able to sign in', groups: ['calendar-users'] });
    expect((await alice('/session')).status).toBe(200);

    const first = await fetch(at('/auth/login'), { redirect: 'manual' });
    const second = await fetch(at('/auth/login'), { redirect: 'manual' });
    const firstState = new URL(first.headers.get('Location')!).searchParams.get('state')!;
    const originalCookie = first.headers.get('Set-Cookie')!;
    expect(originalCookie).toContain('Path=/auth; HttpOnly; SameSite=Lax; Max-Age=900');
    const cookie = originalCookie.split(';')[0];
    const value = cookie.slice(cookie.indexOf('=') + 1);
    const [payload, signature] = value.split('.');
    const login = JSON.parse(Buffer.from(payload, 'base64url').toString());
    const tamperedPayload = Buffer.from(JSON.stringify({ ...login, expires: login.expires + 900_000 })).toString('base64url');
    const tamperedValue = tamperedPayload + '.' + signature;
    const tamperedState = createHash('sha256').update(tamperedValue).digest('hex');
    const callback = (state: string, browserCookie: string) => fetch(at('/auth/callback?code=unused&state=' + state), {
      redirect: 'manual', headers: { Cookie: browserCookie },
    });
    expect((await callback(firstState, second.headers.get('Set-Cookie')!.split(';')[0])).status).toBe(400);
    expect((await callback(tamperedState, 'calendar_oidc_state=' + tamperedValue)).status).toBe(400);
    const now = spyOn(Date, 'now').mockReturnValue(login.expires + 1);
    try {
      const expired = await callback(firstState, cookie);
      expect(expired.status).toBe(400);
      expect(expired.headers.get('Set-Cookie')).toContain('Max-Age=0');
    } finally { now.mockRestore(); }
  } finally { db.close(); }
});


test('HTTPS pending-login cookies are Secure and pending sign-ins expire on restart', async () => {
  const store = openCalendar(':memory:', false);
  try {
    const config = {
      issuer: `${provider.url.origin}/o/calendar/`, clientId: 'calendar-client',
      clientSecret: 'client-secret', scopes: 'openid profile email',
    };
    const auth = createAuth(config, 'https://calendar.example', store);
    const login = await auth.login();
    const value = login.headers.get('Set-Cookie')!;
    expect(value).toContain('; Secure');
    expect(value).toContain('; HttpOnly; SameSite=Lax;');
    const state = new URL(login.headers.get('Location')!).searchParams.get('state');
    const restarted = createAuth(config, 'https://calendar.example', store);
    const callback = await restarted.callback(new Request(`https://calendar.example/auth/callback?code=x&state=${state}`, {
      headers: { Cookie: value.split(';')[0] },
    }));
    expect(callback.status).toBe(400);
    expect(callback.headers.get('Set-Cookie')).toContain('Max-Age=0; Secure');
  } finally { store.close(); }
});

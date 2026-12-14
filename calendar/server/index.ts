import { mkdirSync } from 'node:fs';
import { mkdtemp, readFile, rm, stat } from 'node:fs/promises';
import { createHash, randomBytes, timingSafeEqual } from 'node:crypto';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import type { CalendarEvent, CalendarInfo } from '../src/lib/events';
import { createAuth, issuerUrl, type OidcConfig } from './auth';
import { HttpError, matchesEtag, openCalendar, parseCalendarName, parseEvent, parseEventRange, SHARED, type StoredCalendar, type UiSession } from './events';
import { handlePdfsign } from './pdfsign';
import { startWebhookWorker, type WebhookConfig } from './webhooks';

interface Config {
  adminToken: string;
  feedToken: string;
  pdfsignToken?: string;
  name: string;
  publicUrl?: string;
  webhook?: WebhookConfig;
  oidc?: OidcConfig;
}

type Principal = { kind: 'admin' } | { kind: 'user'; user: UiSession }
  | { kind: 'calendar'; id: string; hash: string };

const calendarId = '(?:shared|[0-9a-f-]{36})';
const calendarIdPattern = new RegExp(`^${calendarId}$`);
const calendarFeedPath = new RegExp(`^/api/v1/calendars/(${calendarId})/feed$`);
const calendarTokenPath = new RegExp(`^/api/v1/calendars/(${calendarId})/token$`);

function digest(value: string) {
  return createHash('sha256').update(value).digest();
}

function json(data: unknown, status = 200, headers?: HeadersInit) {
  const response = Response.json(data, { status, headers });
  response.headers.set('Cache-Control', 'no-store');
  return response;
}

function eventResponse(event: CalendarEvent, status = 200, created = false) {
  const headers = new Headers({ ETag: `"${event.revision}"` });
  if (created) headers.set('Location', `/api/v1/events/${event.id}`);
  return json(event, status, headers);
}

async function requestJson(request: Request): Promise<unknown> {
  if (request.headers.get('Content-Type')?.split(';')[0].trim().toLowerCase() !== 'application/json') {
    throw new HttpError(415, 'Send JSON with Content-Type: application/json.');
  }
  try {
    return await request.json();
  } catch {
    throw new HttpError(400, 'Malformed JSON.');
  }
}

function allow(methods: string) {
  return json({ error: 'Method not allowed.' }, 405, { Allow: methods });
}

function secureResponse(response: Response) {
  response.headers.set('X-Frame-Options', 'DENY');
  response.headers.set('X-Content-Type-Options', 'nosniff');
  response.headers.set('Referrer-Policy', 'no-referrer');
  const existing = response.headers.get('Content-Security-Policy');
  response.headers.set('Content-Security-Policy', existing ? existing + "; frame-ancestors 'none'; base-uri 'none'; form-action 'self'"
    : "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data:; connect-src 'self'; object-src 'none'; base-uri 'none'; form-action 'self'; frame-ancestors 'none'");
  return response;
}

export function createCalendarServer(config: Config, filename: string, webDir: string, port: number, hostname: string) {
  const store = openCalendar(filename, Boolean(config.webhook), config.oidc?.issuer);
  const adminHash = digest(config.adminToken);
  const feedHash = digest(config.feedToken);
  const pdfsignHash = config.pdfsignToken ? digest(config.pdfsignToken) : undefined;
  const auth = createAuth(config.oidc, config.publicUrl, store);
  let snapshotRunning = false;

  const feedUrl = (calendar: string, token?: string) => calendar === SHARED
    ? `${config.publicUrl ?? ''}/feeds/${config.feedToken}.ics`
    : token ? `${config.publicUrl ?? ''}/feeds/${calendar}/${token}.ics` : '';

  function calendarInfo(calendar: StoredCalendar, sharedEditor: boolean): CalendarInfo {
    const personal = calendar.is_shared === 0;
    return { id: calendar.id, name: calendar.name, personal, writable: personal || sharedEditor, feed_url: feedUrl(calendar.id) };
  }

  function defaultCalendar(writable: boolean): CalendarInfo {
    return { id: SHARED, name: config.name, personal: false, feed_url: feedUrl(SHARED), writable };
  }

  function calendars(principal: Exclude<Principal, { kind: 'calendar' }>): CalendarInfo[] {
    const sharedEditor = principal.kind === 'admin' || principal.user.shared_editor;
    const visible = principal.kind === 'admin' ? store.allCalendars() : store.visibleCalendars(principal.user.sub);
    return [defaultCalendar(sharedEditor), ...visible.map((calendar) => calendarInfo(calendar, sharedEditor))];
  }

  /** Checks the token's scope before looking up calendar details. */
  function access(principal: Principal, id: string, write: boolean) {
    if (principal.kind === 'calendar') {
      if (principal.id !== id || store.findCalendarByToken(principal.hash) !== id) {
        throw new HttpError(403, 'This token cannot access the specified calendar.');
      }
      return;
    }
    if (id !== SHARED) {
      const calendar = store.findStoredCalendar(id);
      if (!calendar || (principal.kind === 'user' && !calendar.is_shared && (calendar.owner !== principal.user.sub || calendar.owner_issuer !== principal.user.issuer))) {
        throw new HttpError(404, 'Calendar not found.');
      }
      if (!calendar.is_shared) return;
    }
    if (write && principal.kind === 'user' && !principal.user.shared_editor) {
      throw new HttpError(403, 'You cannot make changes to this calendar.');
    }
  }

  function requireManager(principal: Principal): asserts principal is Exclude<Principal, { kind: 'calendar' }> {
    if (principal.kind === 'calendar') throw new HttpError(403, 'This token can only manage events.');
  }

  function requestedCalendar(request: Request) {
    const id = new URL(request.url).searchParams.get('calendar');
    if (id !== null && !calendarIdPattern.test(id)) throw new HttpError(404, 'Calendar not found.');
    return id;
  }

  async function snapshot() {
    if (snapshotRunning) throw new HttpError(409, 'A calendar backup is already running.');
    snapshotRunning = true;
    let staging: string | undefined;
    try {
      staging = await mkdtemp(join(tmpdir(), 'calendar-backup-'));
      const file = join(staging, 'calendar.sqlite');
      const child = Bun.spawn([process.execPath, join(import.meta.dir, 'snapshot.ts'), resolve(filename), file], {
        stdout: 'ignore', stderr: 'pipe',
      });
      const errors = new Response(child.stderr).text();
      const [exitCode, errorText] = await Promise.all([child.exited, errors]);
      if (exitCode !== 0) throw new Error('Calendar snapshot failed: ' + errorText.slice(0, 1000));
      if ((await stat(file)).size > 128 * 1024 * 1024) {
        throw new HttpError(413, 'The calendar snapshot exceeds 128 MiB.');
      }
      return new Response(await readFile(file), {
        headers: { 'Content-Type': 'application/vnd.sqlite3', 'Cache-Control': 'no-store' },
      });
    } finally {
      snapshotRunning = false;
      if (staging) await rm(staging, { recursive: true, force: true });
    }
  }

  async function route(request: Request) {
    const { pathname } = new URL(request.url);
    const { method } = request;

    if (pathname === '/health' && method === 'GET') return new Response('ok');

    if (pathname.startsWith('/internal/pdfsign/')) {
      const token = /^Bearer (.+)$/i.exec(request.headers.get('Authorization') ?? '')?.[1];
      if (!pdfsignHash || !token || !timingSafeEqual(digest(token), pdfsignHash)) {
        return json({ error: 'Not found.' }, 404);
      }
      if (pathname === '/internal/pdfsign/backup') {
        if (method !== 'GET') return allow('GET');
        return snapshot();
      }
      return handlePdfsign(request, store, json, requestJson, config.publicUrl);
    }

    const feed = /^\/feeds\/([A-Za-z0-9_-]+)\.ics$/.exec(pathname);
    const calendarFeed = /^\/feeds\/([0-9a-f-]{36})\/([A-Za-z0-9_-]{43})\.ics$/.exec(pathname);
    const feedName = feed && timingSafeEqual(digest(feed[1]), feedHash) ? config.name
      : calendarFeed && store.validCalendarFeed(calendarFeed[1], calendarFeed[2])
        ? store.findStoredCalendar(calendarFeed[1])?.name : undefined;
    if (feedName !== undefined) {
      if (method !== 'GET' && method !== 'HEAD') return allow('GET, HEAD');
      const etag = store.feedEtag(feedName, calendarFeed?.[1]);
      const headers = { 'Content-Type': 'text/calendar; charset=utf-8', 'Cache-Control': 'private, no-cache', ETag: etag };
      if (matchesEtag(request, etag)) return new Response(null, { status: 304, headers });
      const body = method === 'HEAD' ? null : store.renderFeed(feedName, { calendar: calendarFeed?.[1] });
      return new Response(body, { headers });
    }

    if (pathname === '/auth/login') return method === 'GET' ? auth.login() : allow('GET');
    if (pathname === '/auth/callback') return method === 'GET' ? auth.callback(request) : allow('GET');
    if (pathname === '/auth/logout') return method === 'POST' ? auth.logout(request) : allow('POST');

    if (pathname.startsWith('/api/')) {
      const token = /^Bearer (.+)$/i.exec(request.headers.get('Authorization') ?? '')?.[1];
      let principal: Principal;
      if (token) {
        const tokenDigest = digest(token);
        if (timingSafeEqual(tokenDigest, adminHash)) {
          principal = { kind: 'admin' };
        } else {
          const hash = tokenDigest.toString('hex');
          const id = store.findCalendarByToken(hash);
          if (!id) return json({ error: 'A valid API token is required.' }, 401, { 'WWW-Authenticate': 'Bearer' });
          principal = { kind: 'calendar', id, hash };
        }
      } else {
        const user = auth.user(request);
        if (!user) {
          return json({ error: 'Sign in to continue.', sign_in: auth.available }, 401, { 'WWW-Authenticate': 'Bearer' });
        }
        // Cookies must not let other sites act for the user.
        if (method !== 'GET' && method !== 'HEAD' && ['cross-site', 'same-site'].includes(request.headers.get('Sec-Fetch-Site') ?? '')) {
          return json({ error: 'Cross-site requests are not allowed.' }, 403);
        }
        principal = { kind: 'user', user };
      }
      if (pathname === '/api/v1/session') {
        if (method !== 'GET') return allow('GET');
        if (principal.kind !== 'user') throw new HttpError(403, 'This endpoint requires a browser session.');
        const { user } = principal;
        return json({ user: { name: user.name, shared_editor: user.shared_editor }, calendars: calendars(principal) });
      }
      if (pathname === '/api/v1/settings') {
        if (method !== 'GET') return allow('GET');
        requireManager(principal);
        return json({ name: config.name, feed_url: feedUrl(SHARED) });
      }
      if (pathname === '/api/v1/calendars') {
        if (method === 'GET' && principal.kind === 'calendar') {
          const calendar = store.findStoredCalendar(principal.id);
          const info = calendar ? calendarInfo(calendar, true) : defaultCalendar(true);
          return json({ calendars: [{ id: info.id, name: info.name, personal: info.personal, writable: true }] });
        }
        requireManager(principal);
        if (method === 'GET') return json({ calendars: calendars(principal) });
        if (method !== 'POST') return allow('GET, POST');
        const body = await requestJson(request) as { name?: unknown; personal?: unknown } | null;
        const personal = body?.personal;
        if (personal !== undefined && typeof personal !== 'boolean') throw new HttpError(400, 'personal must be a boolean.');
        if (principal.kind === 'admin' && personal === true) {
          throw new HttpError(400, 'Sign in as the owner to create a personal calendar.');
        }
        const shared = principal.kind === 'admin' || personal === false;
        const sharedEditor = principal.kind === 'admin' || principal.user.shared_editor;
        if (shared && !sharedEditor) throw new HttpError(403, 'You cannot create shared calendars.');
        const owner = principal.kind === 'admin' ? '' : principal.user.sub;
        const created = store.createCalendar(owner, parseCalendarName(body?.name), shared);
        return json(calendarInfo(created, sharedEditor), 201);
      }
      const feedMatch = calendarFeedPath.exec(pathname);
      if (feedMatch) {
        requireManager(principal);
        const id = feedMatch[1];
        access(principal, id, method !== 'GET');
        if (method === 'GET') return json({ created_at: id === SHARED ? null : store.calendarFeedCreatedAt(id), feed_url: feedUrl(id) });
        if (id === SHARED) throw new HttpError(400, 'Change CALENDAR_FEED_TOKEN to rotate the default shared feed.');
        if (method === 'POST') {
          const { token, created_at } = store.rotateCalendarFeed(id);
          return json({ created_at, feed_url: feedUrl(id, token) }, 201);
        }
        if (method === 'DELETE') {
          store.revokeCalendarFeed(id);
          return new Response(null, { status: 204 });
        }
        return allow('GET, POST, DELETE');
      }
      const tokenMatch = calendarTokenPath.exec(pathname);
      if (tokenMatch) {
        requireManager(principal);
        const id = tokenMatch[1];
        access(principal, id, true);
        if (method === 'GET') return json({ created_at: store.calendarTokenCreatedAt(id) });
        if (method === 'POST') {
          const token = randomBytes(32).toString('base64url');
          const created_at = new Date().toISOString();
          store.saveCalendarToken(id, digest(token).toString('hex'), created_at);
          return json({ token, created_at }, 201);
        }
        if (method === 'DELETE') {
          store.revokeCalendarToken(id);
          return new Response(null, { status: 204 });
        }
        return allow('GET, POST, DELETE');
      }
      const calendarMatch = /^\/api\/v1\/calendars\/([0-9a-f-]{36})$/.exec(pathname);
      if (calendarMatch) {
        requireManager(principal);
        const id = calendarMatch[1];
        if (method === 'PATCH') {
          access(principal, id, true);
          const body = await requestJson(request) as { name?: unknown } | null;
          const renamed = store.renameCalendar(id, parseCalendarName(body?.name));
          return json(calendarInfo(renamed, principal.kind === 'admin' || principal.user.shared_editor));
        }
        if (method === 'DELETE') {
          access(principal, id, true);
          store.deleteCalendar(id);
          return new Response(null, { status: 204 });
        }
        return allow('PATCH, DELETE');
      }
      if (pathname === '/api/v1/events') {
        const calendar = requestedCalendar(request) ?? (principal.kind === 'calendar' ? principal.id : SHARED);
        if (method === 'GET') {
          access(principal, calendar, false);
          return json({ events: store.list(calendar, parseEventRange(new URL(request.url).searchParams)) });
        }
        if (method !== 'POST') return allow('GET, POST');
        access(principal, calendar, true);
        const key = request.headers.get('Idempotency-Key');
        if (key !== null && !/^[A-Za-z0-9._:-]{1,128}$/.test(key)) {
          throw new HttpError(400, 'Idempotency-Key must be 1 to 128 characters and contain only letters, numbers, dots, underscores, colons or hyphens.');
        }
        const input = parseEvent(await requestJson(request));
        if (principal.kind === 'calendar') access(principal, calendar, true);
        const { event, replay } = store.create(input, key, calendar);
        return eventResponse(event, replay ? 200 : 201, true);
      }
      const eventMatch = /^\/api\/v1\/events\/([0-9a-f-]{36})$/.exec(pathname);
      if (eventMatch) {
        const id = eventMatch[1];
        const target = requestedCalendar(request);
        if (target !== null) access(principal, target, false);
        const calendar = store.calendarOf(id);
        if (!calendar || (target !== null && target !== calendar)) throw new HttpError(404, 'Event not found.');
        try {
          access(principal, calendar, false);
        } catch {
          throw new HttpError(404, 'Event not found.');
        }
        const revision = request.headers.get('If-Match');
        if (method === 'GET') return eventResponse(store.get(id, calendar));
        if (method === 'PUT' || method === 'PATCH') {
          access(principal, calendar, true);
          const input = await requestJson(request);
          if (principal.kind === 'calendar') access(principal, calendar, true);
          return eventResponse(store.edit(id, calendar, input, method === 'PATCH', revision));
        }
        if (method === 'DELETE') {
          access(principal, calendar, true);
          store.erase(id, calendar, revision);
          return new Response(null, { status: 204 });
        }
        return allow('GET, PUT, PATCH, DELETE');
      }
    }

    const bundledAsset = /^\/assets\/[\w.-]+$/.test(pathname);
    const pwaAsset = /^\/pwa\/(?:manifest\.webmanifest|[\w-]+\.png)$/.test(pathname);
    if ((method === 'GET' || method === 'HEAD') && (pathname === '/' || bundledAsset || pwaAsset)) {
      const file = Bun.file(join(webDir, pathname === '/' ? 'index.html' : pathname.slice(1)));
      if (await file.exists()) {
        return new Response(method === 'GET' ? file : null, {
          headers: {
            'Content-Type': file.type,
            'Cache-Control': bundledAsset ? 'public, max-age=31536000, immutable' : 'no-cache',
            'X-Content-Type-Options': 'nosniff',
            'Referrer-Policy': 'no-referrer',
          },
        });
      }
    }
    return json({ error: 'Not found.' }, 404);
  }

  const server = Bun.serve({
    port,
    hostname,
    maxRequestBodySize: 32 * 1024,
    async fetch(request) {
      try {
        return secureResponse(await route(request));
      } catch (error) {
        if (error instanceof HttpError) return secureResponse(json({ error: error.message, code: error.code }, error.status));
        console.error('Calendar request failed:', error);
        return secureResponse(json({ error: 'Internal server error.' }, 500));
      }
    },
  });
  const stopWorker = config.webhook ? startWebhookWorker(store, config.webhook) : undefined;

  return {
    server,
    async stop() {
      await server.stop();
      await stopWorker?.();
      store.close();
    },
  };
}

function requiredToken(name: string) {
  const value = Bun.env[name] ?? '';
  if (!/^[A-Za-z0-9_-]{32,128}$/.test(value)) {
    throw new Error(`${name} must be 32 to 128 URL-safe characters (letters, digits, hyphens, underscores).`);
  }
  return value;
}

function httpUrl(value: string, name: string) {
  const url = URL.parse(value);
  if (!url || !['https:', 'http:'].includes(url.protocol) || url.username || url.password || url.hash) {
    throw new Error(`${name} must be an HTTP(S) URL without credentials or a fragment.`);
  }
  return url;
}

if (import.meta.main) {
  const adminToken = requiredToken('CALENDAR_ADMIN_TOKEN');
  const feedToken = requiredToken('CALENDAR_FEED_TOKEN');
  const pdfsignToken = Bun.env.CALENDAR_PDFSIGN_TOKEN ? requiredToken('CALENDAR_PDFSIGN_TOKEN') : undefined;
  if (adminToken === feedToken || pdfsignToken === adminToken || pdfsignToken === feedToken) {
    throw new Error('Use distinct admin, feed and pdfsign tokens.');
  }
  const name = Bun.env.CALENDAR_NAME?.trim() || 'Calendar';
  if (name.length > 120 || /[\x00-\x1f]/.test(name)) throw new Error('CALENDAR_NAME must be a single line of up to 120 characters.');
  const publicUrl = Bun.env.CALENDAR_PUBLIC_URL && httpUrl(Bun.env.CALENDAR_PUBLIC_URL, 'CALENDAR_PUBLIC_URL');
  if (publicUrl && (publicUrl.pathname !== '/' || publicUrl.search)) {
    throw new Error('CALENDAR_PUBLIC_URL must be an origin (scheme and host).');
  }
  const webhook = Bun.env.CALENDAR_WEBHOOK_URL ? {
    url: httpUrl(Bun.env.CALENDAR_WEBHOOK_URL, 'CALENDAR_WEBHOOK_URL'),
    bearer: Bun.env.CALENDAR_WEBHOOK_BEARER_TOKEN,
    secret: Bun.env.CALENDAR_WEBHOOK_SECRET,
  } : undefined;
  const oidcEnv = ['ISSUER', 'CLIENT_ID', 'CLIENT_SECRET'].map((key) => Bun.env[`CALENDAR_OIDC_${key}`]?.trim() ?? '');
  let oidc: OidcConfig | undefined;
  if (oidcEnv.some(Boolean)) {
    if (!oidcEnv.every(Boolean)) {
      throw new Error('Set CALENDAR_OIDC_ISSUER, CALENDAR_OIDC_CLIENT_ID and CALENDAR_OIDC_CLIENT_SECRET together.');
    }
    if (!publicUrl) throw new Error('CALENDAR_OIDC_* requires CALENDAR_PUBLIC_URL for the sign-in callback.');
    issuerUrl(oidcEnv[0]);
    oidc = {
      issuer: oidcEnv[0],
      clientId: oidcEnv[1],
      clientSecret: oidcEnv[2],
      scopes: Bun.env.CALENDAR_OIDC_SCOPES?.trim() || 'openid profile email',
      group: Bun.env.CALENDAR_OIDC_GROUP?.trim() || undefined,
      adminGroup: Bun.env.CALENDAR_OIDC_ADMIN_GROUP?.trim() || undefined,
    };
  } else {
    console.warn('CALENDAR_OIDC_* is not set: the web app cannot sign anyone in. The API still accepts the admin token.');
  }
  const dataDir = resolve(Bun.env.CALENDAR_DATA_DIR || 'data');
  mkdirSync(dataDir, { recursive: true });
  const app = createCalendarServer(
    { adminToken, feedToken, pdfsignToken, name, publicUrl: publicUrl ? publicUrl.origin : undefined, webhook, oidc },
    join(dataDir, 'calendar.sqlite'), resolve('dist'), Number(Bun.env.PORT || 3090), Bun.env.CALENDAR_HOST || '127.0.0.1',
  );
  console.log(`Calendar listening on ${app.server.url}`);
  process.once('SIGTERM', () => void app.stop());
  process.once('SIGINT', () => void app.stop());
}

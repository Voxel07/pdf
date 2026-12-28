import { formatDate, formatDateTime } from './datetime';
import { relogin, waitForLogin } from './relogin.svelte';
import { hasUnsavedWork } from './router.svelte';
import { session } from './session.svelte';
import { toast } from './toast.svelte';

export class ApiError extends Error {
  constructor(public status: number, public code: string, message: string) {
    super(message);
  }
}

async function handle<T>(res: Response): Promise<T> {
  if (!res.ok) {
    let msg = res.statusText;
    let code = 'error';
    try {
      const j = await res.json();
      msg = j.error ?? msg;
      code = j.code ?? code;
    } catch {}
    throw new ApiError(res.status, code, msg);
  }
  const ct = res.headers.get('content-type') ?? '';
  return (ct.includes('application/json') ? res.json() : res.blob()) as Promise<T>;
}

export async function request<T = any>(method: string, url: string, body?: unknown, headers: Record<string, string> = {}): Promise<T> {
  const init: RequestInit = { method, headers: { ...headers } };
  if (body instanceof FormData) {
    init.body = body;
  } else if (body !== undefined) {
    (init.headers as Record<string, string>)['content-type'] = 'application/json';
    init.body = JSON.stringify(body);
  }
  return handle<T>(await fetch(url, init));
}

// ---------------------------------------------------------------------------------------
// Admin API

function toLogin(): never {
  location.href = `/auth/login?next=${encodeURIComponent(location.pathname + location.search)}`;
  throw new ApiError(401, 'unauthorized', 'Redirecting to login…');
}

/** The session ended. Reading a page goes through the login and comes back. When something
 * would be lost, this waits for a login in another tab, and the caller then tries again. */
async function sessionEnded(method: string): Promise<void> {
  if (!session.user || (method === 'GET' && !relogin.open && !hasUnsavedWork())) toLogin();
  try {
    await waitForLogin();
  } catch {
    throw new ApiError(401, 'unauthorized', 'You are signed out, so this was not saved. Try again to sign in.');
  }
}

async function adminReq<T>(method: string, path: string, body?: unknown, headers?: Record<string, string>): Promise<T> {
  try {
    return await request<T>(method, `/api/admin${path}`, body, headers);
  } catch (e) {
    if (!(e instanceof ApiError && e.status === 401)) throw e;
    await sessionEnded(method);
    return adminReq<T>(method, path, body, headers);
  }
}

export const admin = {
  get: <T = any>(path: string) => adminReq<T>('GET', path),
  post: <T = any>(path: string, body?: unknown, headers?: Record<string, string>) => adminReq<T>('POST', path, body ?? {}, headers),
  put: <T = any>(path: string, body: unknown) => adminReq<T>('PUT', path, body),
  del: <T = any>(path: string, body?: unknown) => adminReq<T>('DELETE', path, body),
  duplicateTemplate: (id: string, name?: string) => adminReq<Template>('POST', `/templates/${id}/duplicate`, name ? { name } : {}),
  replaceTemplatePdf: (id: string, file: File) => {
    const body = new FormData();
    body.append('file', file);
    return adminReq<Template>('PUT', `/templates/${id}/pdf`, body);
  },
  blob: (path: string) => adminReq<Blob>('GET', path),
};

export interface CurrentUser {
  id: string;
  username: string;
  name: string;
  email: string | null;
  role: 'admin' | 'staff';
}

export async function downloadBlob(blob: Blob, filename: string) {
  const url = URL.createObjectURL(blob);
  const a = document.createElement('a');
  a.href = url;
  a.download = filename;
  document.body.appendChild(a);
  a.click();
  a.remove();
  setTimeout(() => URL.revokeObjectURL(url), 10_000);
  toast(`Downloaded ${filename}`);
}

export async function adminDownload(path: string, fallbackName: string): Promise<void> {
  const { blob, filename } = await adminFetch(path, fallbackName);
  await downloadBlob(blob, filename);
}

/** Fetches an admin file as a blob together with the file name the server suggests. */
export async function adminFetch(path: string, fallbackName: string): Promise<{ blob: Blob; filename: string }> {
  const res = await fetch(`/api/admin${path}`);
  if (res.status === 401) {
    await sessionEnded('GET');
    return adminFetch(path, fallbackName);
  }
  if (!res.ok) return handle(res);
  const m = /filename="([^"]+)"/.exec(res.headers.get('content-disposition') ?? '');
  return { blob: await res.blob(), filename: m?.[1] ?? fallbackName };
}

// ---------------------------------------------------------------------------------------
// Types

export type FieldKind = 'text' | 'date' | 'number' | 'select' | 'checkbox' | 'signature';

/** Value of a ticked checkbox field; an unticked one has none. */
export const CHECKED = 'true';

export interface Field {
  id: string;
  name: string;
  type: FieldKind;
  required: boolean;
  section: number;
  page: number;
  x: number;
  y: number;
  w: number;
  h: number;
  options?: string[];
  font_size?: number;
  format?: string;
  autofill?: string;
  min?: number;
  max?: number;
  placeholder?: string;
  source_ref?: string;
}

export interface Section {
  id: number;
  name: string;
  required: boolean;
}

export interface Template {
  id: string;
  slug: string;
  name: string;
  description: string;
  category: 'standard' | 'handout';
  validity_days: number | null;
  page_count: number;
  pdf_sha256: string;
  fields: Field[];
  sections: Section[];
  source: string | null;
  archived: boolean;
  created_at: string;
  updated_at: string;
  submission_count?: number;
}

export interface SubmissionSummary {
  id: string;
  template_id: string;
  template_slug: string;
  template_name: string;
  person_id: string;
  person_name: string;
  status: 'pending' | 'completed' | 'revoked' | 'expired';
  valid: boolean;
  valid_until: string | null;
  created_at: string;
  updated_at: string;
  completed_at: string | null;
  locked: boolean;
  source: string | null;
  url: string;
}

export interface ActivityEntry {
  id: number;
  created_at: string;
  level: 'info' | 'warn' | 'error';
  category: string;
  actor: string | null;
  message: string;
}

export interface PersonGroup {
  id: string;
  name: string;
}

export interface PersonListItem {
  id: string;
  name: string;
  email: string | null;
  zip: string | null;
  notes: string;
  created_at: string;
  discord_accounts: { discord_id: string; username: string | null }[];
  groups: PersonGroup[];
  submission_count: number;
  /** Someone else has the same name, in any spelling. */
  same_name: boolean;
  /** Continues the list after this person, in the order that was asked for. */
  sort_key: string;
}

export interface ApiKey {
  id: string;
  name: string;
  access: 'full' | 'status';
  created_by: string | null;
  created_at: string;
  last_used_at: string | null;
  expires_at: string | null;
}

export function fmtDate(s?: string | null) {
  if (!s) return '—';
  // Date-only values describe a local calendar day, rather than midnight in UTC.
  const day = /^(\d{4})-(\d{2})-(\d{2})$/.exec(s);
  return formatDate(day ? new Date(+day[1], +day[2] - 1, +day[3]) : new Date(s));
}
export const fmtDateTime = (s?: string | null) => (s ? formatDateTime(new Date(s)) : '—');

export function randomId(len = 10) {
  const a = 'abcdefghijkmnopqrstuvwxyz23456789';
  let s = '';
  const buf = crypto.getRandomValues(new Uint8Array(len));
  for (const b of buf) s += a[b % a.length];
  return s;
}

export async function copy(text: string, what = 'Link') {
  try {
    await navigator.clipboard.writeText(text);
    toast(`${what} copied to the clipboard`);
  } catch {
    prompt('Copy:', text);
  }
}

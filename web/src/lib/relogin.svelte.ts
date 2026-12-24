import type { CurrentUser } from './api';
import { session } from './session.svelte';

/** Admin sessions are short on purpose. When one ends while there is work on the page, the
 * user signs in again in a second tab and the waiting requests continue; see
 * SessionExpired.svelte. */
export const relogin = $state({ open: false, blocked: false });

const CHANNEL = 'pdfsign-login';
let waiting: { promise: Promise<void>; resolve: () => void; reject: () => void } | null = null;

/** Resolves once the same user is signed in again, rejects when they dismiss the dialog. */
export function waitForLogin(): Promise<void> {
  if (!waiting) {
    let resolve!: () => void;
    let reject!: () => void;
    const promise = new Promise<void>((yes, no) => ((resolve = yes), (reject = no)));
    waiting = { promise, resolve, reject };
    relogin.blocked = false;
    relogin.open = true;
  }
  return waiting.promise;
}

function finish(signedIn: boolean) {
  const w = waiting;
  waiting = null;
  relogin.open = false;
  if (signedIn) w?.resolve();
  else w?.reject();
}

export const dismissLogin = () => finish(false);

export function openLogin() {
  relogin.blocked = !window.open(`/auth/login?next=${encodeURIComponent('/admin/signed-in')}`, '_blank');
}

/** Continues when the browser has a session again. */
export async function checkLogin() {
  if (!waiting) return;
  const res = await fetch('/api/admin/me').catch(() => null);
  if (!res?.ok || !waiting) return;
  const user: CurrentUser = (await res.json()).user;
  // someone else signed in: never send the previous user's changes under their name
  if (user.id !== session.user?.id) return location.reload();
  session.user = user;
  finish(true);
}

/** Called by the sign-in tab when it is done. */
export function announceLogin() {
  const channel = new BroadcastChannel(CHANNEL);
  channel.postMessage('signed-in');
  channel.close();
}

export function onLogin(callback: () => void) {
  const channel = new BroadcastChannel(CHANNEL);
  channel.onmessage = callback;
  return () => channel.close();
}

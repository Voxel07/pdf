/** Alerts in the top right corner, drawn by Toasts.svelte. Every action the user starts
 * reports its result here. */
export interface Toast {
  id: number;
  kind: 'ok' | 'error';
  text: string;
}

export const toasts = $state<Toast[]>([]);
let nextId = 1;

export function dismissToast(id: number) {
  const i = toasts.findIndex((t) => t.id === id);
  if (i >= 0) toasts.splice(i, 1);
}

export function toast(text: string, kind: Toast['kind'] = 'ok') {
  // the same message again starts over instead of piling up
  const same = toasts.find((t) => t.text === text && t.kind === kind);
  if (same) dismissToast(same.id);
  toasts.push({ id: nextId++, kind, text });
  if (toasts.length > 5) toasts.shift();
}

/** Moves the alerts above everything else: a popover or dialog covers those opened before it. */
export function raiseToasts() {
  const region = document.getElementById('toasts');
  if (!region || !toasts.length) return;
  if (region.matches(':popover-open')) region.hidePopover();
  region.showPopover();
}

export const errorText = (e: unknown) => (e instanceof Error ? e.message : String(e));
export const toastError = (e: unknown) => toast(errorText(e), 'error');

/** Runs an action and reports how it went; false when it failed. */
export async function attempt(action: () => Promise<unknown>, done?: string): Promise<boolean> {
  try {
    await action();
  } catch (e) {
    toastError(e);
    return false;
  }
  if (done) toast(done);
  return true;
}

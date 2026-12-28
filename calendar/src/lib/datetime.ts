// Copied from pdfsign (web/src/lib/datetime.ts) so both apps format dates alike.
// Every date is shown as dd.mm.yyyy and every time in 24-hour format, whatever the browser's locale.
const pad = (n: number) => String(n).padStart(2, '0');

export const formatDate = (d: Date) => `${pad(d.getDate())}.${pad(d.getMonth() + 1)}.${String(d.getFullYear()).padStart(4, '0')}`;
export const formatTime = (d: Date) => `${pad(d.getHours())}:${pad(d.getMinutes())}`;
export const formatDateTime = (d: Date) => `${formatDate(d)} ${formatTime(d)}:${pad(d.getSeconds())}`;

/** `2026-12-24` as `24.12.2026`; anything else is returned unchanged. */
export const isoToText = (iso: string) => iso.replace(/^(\d{4})-(\d{2})-(\d{2})$/, '$3.$2.$1');

/** Parses `24.12.2026`, `1.2.2026` or `24122026` (phone keypads have no dot) into `YYYY-MM-DD`. */
export function textToIso(text: string): string | undefined {
  const m = /^(\d{1,2})\.(\d{1,2})\.(\d{4})$/.exec(text.trim()) ?? /^(\d{2})(\d{2})(\d{4})$/.exec(text.trim());
  if (!m) return undefined;
  const iso = `${m[3]}-${m[2].padStart(2, '0')}-${m[1].padStart(2, '0')}`;
  const date = new Date(iso + 'T00:00:00Z');
  return !isNaN(+date) && date.toISOString().startsWith(iso) ? iso : undefined;
}

/** Puts the dots of `dd.mm.yyyy` into a date while it is typed; other text is returned unchanged. */
export function withDots(text: string): string {
  if (!/^[\d.]*$/.test(text)) return text;
  const parts = [''];
  for (const c of text) {
    const last = parts.length - 1;
    if (c === '.') {
      if (parts[last] && last < 2) parts.push('');
    } else if (last < 2 && parts[last].length === 2) parts.push(c);
    else parts[last] += c;
  }
  if (parts.length < 3 && parts.at(-1)!.length === 2) parts.push('');
  return parts.join('.');
}

/** `oninput` for date text: adds the dots while typing at the end, never while deleting or correcting. */
export function dotDate(e: Event) {
  const input = e.currentTarget as HTMLInputElement;
  if ((e as InputEvent).inputType?.startsWith('delete') || input.selectionStart !== input.value.length) return;
  const text = withDots(input.value);
  if (text !== input.value) input.value = text;
}

/** Parses `18:05`, `9:30` or `1805` into `HH:MM`. */
export function textToTime(text: string): string | undefined {
  const m = /^(\d{1,2}):(\d{2})$/.exec(text.trim()) ?? /^(\d{2})(\d{2})$/.exec(text.trim());
  return m && +m[1] < 24 && +m[2] < 60 ? `${m[1].padStart(2, '0')}:${m[2]}` : undefined;
}

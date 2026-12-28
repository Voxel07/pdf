import type { Field } from './api';

/** Today in the signer's own time zone, as yyyy-mm-dd. */
export function localToday() {
  const now = new Date();
  return `${now.getFullYear()}-${String(now.getMonth() + 1).padStart(2, '0')}-${String(now.getDate()).padStart(2, '0')}`;
}

function displayDate(iso: string, fmt?: string) {
  const [y, m, d] = iso.split('-');
  if (!y || !m || !d) return iso;
  return (fmt ?? 'DD.MM.YYYY').replace('YYYY', y).replace('MM', m).replace('DD', d);
}

/** What the server will put into a field that the signer cannot edit. */
export function autofillPreview(f: Field, personName: string) {
  if (f.autofill === 'person_name') return personName;
  if (f.autofill === 'today') return displayDate(localToday(), f.format);
  if (f.autofill === 'discord_id') return 'Discord ID';
  return '';
}

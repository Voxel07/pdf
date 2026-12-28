import { randomId, type Field, type FieldKind, type Section } from './api';

/** The part of a template that the editor lays out on the page. */
export type Layout = { fields: Field[]; sections: Section[] };

export const KINDS: { kind: FieldKind; label: string; icon: string; w: number; h: number }[] = [
  { kind: 'text', label: 'Text', icon: 'T', w: 0.25, h: 0.025 },
  { kind: 'date', label: 'Date', icon: '📅', w: 0.15, h: 0.025 },
  { kind: 'number', label: 'Number', icon: '#', w: 0.1, h: 0.025 },
  { kind: 'select', label: 'Select', icon: '▾', w: 0.2, h: 0.025 },
  { kind: 'checkbox', label: 'Checkbox', icon: '☑', w: 0.025, h: 0.018 },
  { kind: 'signature', label: 'Signature', icon: '✍', w: 0.22, h: 0.06 },
];
export const kindInfo = (k: FieldKind) => KINDS.find((x) => x.kind === k)!;

export const clamp = (v: number, lo = 0, hi = 1) => Math.max(lo, Math.min(hi, v));
export const sectionColor = (sid: number) => `hsl(${(sid * 67 + 215) % 360} 70% 45%)`;

/** `base`, or the next free number after it when another field has that name. */
export function uniqueName(fields: Field[], base: string) {
  const names = new Set(fields.map((f) => f.name.toLowerCase()));
  if (!names.has(base.toLowerCase())) return base;
  const m = /^(.*?)(\d+)$/.exec(base);
  const stem = m ? m[1] : base + ' ';
  let n = m ? parseInt(m[2]) : 1;
  while (names.has(`${stem}${n}`.toLowerCase())) n++;
  return `${stem}${n}`;
}

/** Changes a field's type and drops the settings that the new type does not have. */
export function changeType(fields: Field[], f: Field, type: FieldKind) {
  if (f.type === type) return;
  const from = kindInfo(f.type), to = kindInfo(type);
  if (new RegExp(`^${from.label} \\d+$`).test(f.name)) f.name = uniqueName(fields, `${to.label} 1`);
  // a checkbox is a small square, every other type needs room to write
  if (type === 'checkbox') f.w = Math.min(f.w, to.w);
  else if (f.type === 'checkbox') f.w = Math.max(f.w, Math.min(to.w, 1 - f.x));
  f.type = type;
  if (type === 'checkbox' || type === 'signature') f.autofill = f.placeholder = f.font_size = undefined;
  if (type !== 'number') f.min = f.max = undefined;
  if (type !== 'date') f.format = undefined;
  if (type !== 'select') f.options = undefined;
  else if (!f.options?.length) f.options = ['Option A', 'Option B'];
}

/** "Row 3" becomes "Row 5" for by = 2. */
function bump(name: string, by: number) {
  const m = /^(.*?)(\d+)(\D*)$/.exec(name);
  return m ? `${m[1]}${parseInt(m[2]) + by}${m[3]}` : `${name} ${by + 1}`;
}

export function sectionHeight(fields: Field[], sid: number) {
  const fs = fields.filter((f) => f.section === sid);
  if (!fs.length) return 0;
  return Math.max(...fs.map((f) => f.y + f.h)) - Math.min(...fs.map((f) => f.y));
}

/**
 * Copies a section's fields up to `copies` times, each `offset` (a fraction of the page) further
 * down, e.g. for the rows of an equipment list. Returns how many copies fit on the page.
 */
export function repeatSection(layout: Layout, s: Section, copies: number, offset: number) {
  const fs = layout.fields.filter((f) => f.section === s.id);
  // only copies that fit entirely are made; clamping them to the bottom edge would stack
  // rows on top of each other
  const fits = (i: number) => fs.every((f) => f.y + offset * i + f.h <= 1 + 1e-6);
  let made = 0;
  while (made < copies && fits(made + 1)) made++;
  let nextId = Math.max(...layout.sections.map((x) => x.id)) + 1;
  for (let i = 1; i <= made; i++) {
    const sid = nextId++;
    layout.sections.push({ id: sid, name: bump(s.name, i), required: false });
    for (const f of fs) {
      layout.fields.push({ ...f, options: f.options && [...f.options], id: randomId(), section: sid, y: clamp(f.y + offset * i, 0, 1 - f.h), name: uniqueName(layout.fields, bump(f.name, i)) });
    }
  }
  return made;
}

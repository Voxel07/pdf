<script lang="ts">
  import type { Field, Section } from '../../lib/api';
  import { changeType, KINDS } from '../../lib/template-layout';

  /** Settings of the field that is selected in the template editor. */
  let { field = $bindable(), fields, sections, locked, sectionLocked, touch, onclose, onduplicate, onremove }: {
    field: Field;
    fields: Field[];
    sections: Section[];
    locked: boolean;
    sectionLocked: (id: number) => boolean;
    /** Marks the template as changed. */
    touch: () => void;
    onclose: () => void;
    onduplicate: () => void;
    onremove: () => void;
  } = $props();
</script>

<div class="card">
  {#if locked}<p class="small muted">🔒 Existing signed field. Duplicate the template to edit it.</p>{/if}
  <fieldset disabled={locked}>
  <div class="row"><h3 class="grow" style="margin:0">Field</h3><button class="small ghost" onclick={onclose}>✕</button></div>
  <div class="field" style="margin-top:10px"><span class="small muted" id="ft">Type (click to change)</span>
    <div class="types" role="group" aria-labelledby="ft">
      {#each KINDS as k}<button type="button" class="small" aria-pressed={field.type === k.kind} onclick={() => { changeType(fields, field, k.kind); touch(); }}>{k.icon} {k.label}</button>{/each}
    </div>
  </div>
  <div class="field"><label for="fn">Name (shown to signer, unique)</label><input id="fn" bind:value={field.name} oninput={touch} /></div>
    <div class="field"><label for="fs">Section</label>
      <select id="fs" bind:value={field.section} onchange={touch}>{#each sections as s}<option value={s.id} disabled={sectionLocked(s.id)}>{s.name}{sectionLocked(s.id) ? ' (locked)' : ''}</option>{/each}</select>
    </div>
  <div class="row" style="margin-bottom:10px">
    <label class="inline"><input type="checkbox" bind:checked={field.required} onchange={touch} /> required</label>
  </div>
  {#if field.type !== 'checkbox'}
  <div class="field"><label for="fa">Autofill (not editable by signer)</label>
    <select id="fa" value={field.autofill ?? ''} onchange={(e) => { field.autofill = (e.target as HTMLSelectElement).value || undefined; touch(); }}>
      <option value="">— none —</option>
      <option value="person_name">Registered name</option>
      <option value="today">Date of signing</option>
      <option value="discord_id">Discord ID</option>
    </select>
  </div>
  {:else}
    <p class="small muted">The PDF gets a check mark when the signer ticks this. Mark it required if the signer must tick it.</p>
  {/if}
  {#if field.type === 'select'}
    <div class="field"><label for="fo">Options (one per line)</label>
      <textarea id="fo" rows="6" value={(field.options ?? []).join('\n')} oninput={(e) => { field.options = (e.target as HTMLTextAreaElement).value.split('\n').map((s) => s.trim()).filter(Boolean); touch(); }}></textarea>
    </div>
  {/if}
  {#if field.type === 'date'}
    <div class="field"><label for="fd">Date format in PDF</label>
      <select id="fd" value={field.format ?? 'DD.MM.YYYY'} onchange={(e) => { field.format = (e.target as HTMLSelectElement).value; touch(); }}>
        {#each ['DD.MM.YYYY', 'YYYY-MM-DD', 'MM/DD/YYYY', 'DD/MM/YYYY'] as f}<option>{f}</option>{/each}
      </select>
    </div>
  {/if}
  {#if field.type === 'number'}
    <div class="grid2">
      <div class="field"><label for="fmin">Min</label><input id="fmin" type="number" value={field.min ?? ''} oninput={(e) => { const v = (e.target as HTMLInputElement).value; field.min = v === '' ? undefined : +v; touch(); }} /></div>
      <div class="field"><label for="fmax">Max</label><input id="fmax" type="number" value={field.max ?? ''} oninput={(e) => { const v = (e.target as HTMLInputElement).value; field.max = v === '' ? undefined : +v; touch(); }} /></div>
    </div>
  {/if}
  {#if field.type !== 'signature' && field.type !== 'checkbox'}
    <div class="grid2">
      <div class="field"><label for="ffs">Font size (pt, auto if empty)</label><input id="ffs" type="number" min="4" max="40" value={field.font_size ?? ''} oninput={(e) => { const v = (e.target as HTMLInputElement).value; field.font_size = v === '' ? undefined : +v; touch(); }} /></div>
      <div class="field"><label for="fph">Placeholder</label><input id="fph" value={field.placeholder ?? ''} oninput={(e) => { field.placeholder = (e.target as HTMLInputElement).value || undefined; touch(); }} /></div>
    </div>
  {/if}
  <div class="row">
    <button class="small" onclick={onduplicate}>Duplicate</button>
    <button class="small danger" onclick={onremove}>Delete</button>
  </div>
  <p class="small muted" style="margin-top:8px">Arrow keys move (Shift = faster), Del removes, Ctrl+D duplicates.</p>
  </fieldset>
</div>

<style>
  fieldset { border: 0; padding: 0; margin: 0; min-width: 0; }
  .card { padding: 14px; }
  .types { display: grid; grid-template-columns: repeat(3, 1fr); gap: 6px; margin-top: 4px; }
  .types [aria-pressed='true'] { background: var(--accent-soft); border-color: var(--accent); color: var(--accent-text); }
</style>

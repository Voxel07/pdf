<script lang="ts">
  import type { Section } from '../../lib/api';
  import { repeatSection, sectionColor, sectionHeight, type Layout } from '../../lib/template-layout';
  import { toast } from '../../lib/toast.svelte';

  /** The sections of the template in the editor. */
  let { layout = $bindable(), sectionLocked, touch, onadd, onremove }: {
    layout: Layout;
    sectionLocked: (id: number) => boolean;
    /** Marks the template as changed. */
    touch: () => void;
    onadd: () => void;
    onremove: (s: Section) => void;
  } = $props();

  let repeatCount = $state<Record<number, number>>({});
  let repeatOffset = $state<Record<number, number>>({});
  /** Distance between copies in percent of the page: right below the section unless set. */
  const offsetOf = (sid: number) => repeatOffset[sid] ?? +(sectionHeight(layout.fields, sid) * 100 + 0.3).toFixed(2);

  function repeat(s: Section) {
    if (!layout.fields.some((f) => f.section === s.id)) return toast('Add fields to this section first.', 'error');
    const copies = repeatCount[s.id] ?? 1;
    const made = repeatSection(layout, s, copies, offsetOf(s.id) / 100);
    if (made < copies) toast(made ? `Only ${made} of ${copies} copies fit on the page.` : 'No copy fits below this section on the page.', 'error');
    if (made) touch();
  }
</script>

<div class="card">
  <div class="row"><h3 class="grow" style="margin:0">Sections</h3><button class="small" onclick={onadd}>+ Add</button></div>
  <p class="small muted">Each section locks when signed. Required sections must be filled at the first signing.</p>
  {#each layout.sections as s (s.id)}
    <div class="section" style="--c:{sectionColor(s.id)}">
      {#if sectionLocked(s.id)}<span class="badge">🔒 Existing section</span>{/if}
      <fieldset disabled={sectionLocked(s.id)}>
      <div class="row">
        <input class="grow" bind:value={s.name} oninput={touch} style="flex:1;width:auto" />
        <label class="inline small"><input type="checkbox" bind:checked={s.required} onchange={touch} /> req.</label>
        <button class="small ghost" title="Delete section" onclick={() => onremove(s)}>🗑</button>
      </div>
      <div class="small muted">{layout.fields.filter((f) => f.section === s.id).length} fields</div>
      <details>
        <summary class="small">Repeat below…</summary>
        <div class="row small" style="margin-top:6px">
          <input type="number" min="1" max="100" style="width:64px" value={repeatCount[s.id] ?? 1} oninput={(e) => (repeatCount[s.id] = +(e.target as HTMLInputElement).value)} /> copies,
          offset
          <input type="number" step="0.05" style="width:80px" value={offsetOf(s.id)} oninput={(e) => (repeatOffset[s.id] = +(e.target as HTMLInputElement).value)} /> % page
          <button class="small" onclick={() => repeat(s)}>Repeat</button>
        </div>
      </details>
      </fieldset>
    </div>
  {/each}
</div>

<style>
  fieldset { border: 0; padding: 0; margin: 0; min-width: 0; }
  .card { padding: 14px; }
  .section { border-left: 3px solid var(--c); padding: 6px 0 6px 10px; margin: 8px 0; }
</style>

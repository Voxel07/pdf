<script lang="ts">
  import { CHECKED, type Field } from '../lib/api';
  import { dotDate, isoToText, textToIso } from '../lib/datetime';
  import type { PdfDoc } from '../lib/pdf';
  import PdfViewer from '../lib/PdfViewer.svelte';
  import { autofillPreview } from '../lib/signing-fields';

  /** The document with its stored values, and an input right on the page for each field that is being filled in. */
  let { doc, fields, values, input = $bindable(), active, canFill, personName, onsign, onadd }: {
    doc: PdfDoc;
    fields: Field[];
    values: Record<string, { value: string; display?: string | null; image?: string | null }>;
    input: Record<string, string>;
    active: Record<number, boolean>;
    canFill: (f: Field) => boolean;
    personName: string;
    onsign: (f: Field) => void;
    /** A field of a section that is not being filled in yet was clicked. */
    onadd: (f: Field) => void;
  } = $props();

  const isEditable = (f: Field) => canFill(f) && !!active[f.section];

  function boxStyle(f: Field) {
    return `left:${f.x * 100}%;top:${f.y * 100}%;width:${f.w * 100}%;height:${f.h * 100}%`;
  }

  /** Text size as pdf.rs draws it, relative to the page width. */
  function fontSize(f: Field, page: { widthPt: number; heightPt: number }) {
    const points = f.font_size ?? Math.min(12, Math.max(6, f.h * page.heightPt * 0.68));
    return (points / page.widthPt) * 100;
  }
</script>

{#snippet check()}
  <svg class="check" viewBox="0 0 100 100" role="img" aria-label="checked"><path d="M16 52 40 78 84 22" /></svg>
{/snippet}

<!-- an input drawn right on the PDF, in the size its text gets there -->
{#snippet cell(f: Field)}
  {#if f.type === 'signature'}
    <button type="button" class="cell" id="in-{f.id}" aria-label="{f.name}: sign" onclick={() => onsign(f)}>
      {#if input[f.id]}<img src={input[f.id]} alt="signature" />{:else}<span class="ph">✍ Sign</span>{/if}
    </button>
  {:else if f.type === 'checkbox'}
    <button type="button" class="cell" id="in-{f.id}" role="checkbox" aria-checked={input[f.id] === CHECKED} aria-label={f.name} onclick={() => (input[f.id] = input[f.id] === CHECKED ? '' : CHECKED)}>
      {#if input[f.id] === CHECKED}{@render check()}{/if}
    </button>
  {:else if f.type === 'select'}
    <select class="cell" id="in-{f.id}" aria-label={f.name} bind:value={input[f.id]}>
      <option value="">{f.name}</option>
      {#each f.options ?? [] as o}<option value={o}>{o}</option>{/each}
    </select>
  {:else if f.type === 'date'}
    <input class="cell" id="in-{f.id}" type="text" inputmode="numeric" autocomplete="off" aria-label="{f.name} (dd.mm.yyyy)" placeholder="dd.mm.yyyy" value={isoToText(input[f.id] ?? '')} oninput={dotDate} onchange={(e) => (input[f.id] = textToIso(e.currentTarget.value) ?? e.currentTarget.value.trim())} />
  {:else if f.type === 'number'}
    <input class="cell" id="in-{f.id}" type="number" step="any" min={f.min} max={f.max} aria-label={f.name} placeholder={f.placeholder ?? f.name} value={input[f.id] ?? ''} oninput={(e) => (input[f.id] = e.currentTarget.value)} />
  {:else}
    <input class="cell" id="in-{f.id}" type="text" aria-label={f.name} placeholder={f.placeholder ?? f.name} bind:value={input[f.id]} />
  {/if}
{/snippet}

<PdfViewer {doc}>
  {#snippet overlay(page)}
    {#each fields.filter((f) => f.page === page.index) as f (f.id)}
      {const stored = $derived(values[f.id])}
      {#if isEditable(f)}
        <div class={['box editable', { required: f.required }]} style={boxStyle(f)} style:font-size="{fontSize(f, page)}cqw" title={f.name}>
          {@render cell(f)}
        </div>
      {:else if !stored && canFill(f)}
        <button type="button" class="box openable" style={boxStyle(f)} title={f.name} aria-label="Fill in {f.name}" onclick={() => onadd(f)}></button>
      {:else}
        <div class="box" style={boxStyle(f)} style:font-size="{fontSize(f, page)}cqw">
          {#if stored?.image}<img src={stored.image} alt="signature" />
          {:else if stored && f.type === 'checkbox'}{@render check()}
          {:else if stored}<span>{stored.display ?? stored.value}</span>
          {:else if f.autofill && active[f.section]}<span class="auto">{autofillPreview(f, personName)}</span>{/if}
        </div>
      {/if}
    {/each}
  {/snippet}
</PdfViewer>

<style>
  .box {
    position: absolute; padding: 0; border: 0; border-radius: 2px; background: transparent;
    display: flex; align-items: center; overflow: hidden; color: #111; line-height: 1.15;
    font-family: Helvetica, Arial, sans-serif; font-weight: 400; cursor: default; justify-content: flex-start;
  }
  .box.editable { background: rgba(47, 91, 211, 0.12); outline: 1.5px solid rgba(47, 91, 211, 0.7); }
  .box.editable.required { outline-color: rgba(214, 120, 0, 0.85); background: rgba(255, 170, 0, 0.12); }
  .box.editable:focus-within { background: #fff; outline-width: 2.5px; }
  .box.openable { background: rgba(120, 130, 150, 0.08); outline: 1px dashed rgba(120, 130, 150, 0.5); cursor: pointer; }
  .box .cell {
    width: 100%; height: 100%; min-width: 0; min-height: 0; margin: 0; padding: 0 2px; border: 0; border-radius: 0; outline: none;
    background: transparent; color: #111; font: inherit; display: flex; align-items: center; justify-content: flex-start; color-scheme: light;
  }
  .box button.cell { cursor: pointer; justify-content: center; }
  .box .cell::placeholder { color: rgba(47, 91, 211, 0.75); }
  .box img { max-width: 100%; max-height: 100%; margin: auto; display: block; }
  .box .check { width: 100%; height: 100%; }
  .box .check path { fill: none; stroke: #111; stroke-width: 11; stroke-linecap: round; stroke-linejoin: round; }
  .box span { white-space: nowrap; overflow: hidden; text-overflow: ellipsis; padding: 0 2px; }
  .box .ph { color: rgba(47, 91, 211, 0.85); font-size: 0.9em; }
  .box .auto { color: #444; }
</style>

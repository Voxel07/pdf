<script lang="ts">
  import { CHECKED, type Field, type Section } from '../lib/api';
  import DateInput from '../lib/DateInput.svelte';
  import { autofillPreview, localToday } from '../lib/signing-fields';

  /** One section of the document as a list of text boxes. */
  let { section, fields, unnamed, input = $bindable(), active = $bindable(), personName, onsign }: {
    section: Section;
    fields: Field[];
    /** The only section of the document, which needs no heading. */
    unnamed: boolean;
    input: Record<string, string>;
    active: boolean;
    personName: string;
    onsign: (f: Field) => void;
  } = $props();
</script>

<div class={['card sec-card', { inactive: !active }]}>
  {#if !unnamed || !section.required}
    <div class="row">
      {#if !unnamed}<h3 class="grow" style="margin:0">{section.name}</h3>{/if}
      {#if section.required}
        <span class="badge pending">required</span>
      {:else}
        <label class="inline"><input type="checkbox" bind:checked={active} /> fill now</label>
      {/if}
    </div>
  {/if}
  {#if active}
    <div class="fields">
      {#each fields as f (f.id)}
        <div class="field">
          {#if f.type === 'checkbox'}
            <label class="inline"><input id="in-{f.id}" type="checkbox" checked={input[f.id] === CHECKED} onchange={(e) => (input[f.id] = e.currentTarget.checked ? CHECKED : '')} /> <span>{f.name}{#if f.required}<span class="req"> *</span>{/if}</span></label>
          {:else}
            <label for="in-{f.id}">{f.name}{#if f.required && !f.autofill}<span class="req"> *</span>{/if}</label>
            {#if f.autofill}
              <div class="auto-val">{autofillPreview(f, personName)} <span class="muted small">(filled automatically)</span></div>
            {:else if f.type === 'signature'}
              {#if input[f.id]}
                <div class="sig-preview"><img class="signature" src={input[f.id]} alt="signature" /><button class="small" id="in-{f.id}" onclick={() => onsign(f)}>Redo</button><button class="small ghost" onclick={() => delete input[f.id]}>Remove</button></div>
              {:else}
                <button id="in-{f.id}" class="sign-btn" onclick={() => onsign(f)}>✍ Click to sign</button>
              {/if}
            {:else if f.type === 'date'}
              <div class="row"><DateInput id="in-{f.id}" bind:value={input[f.id]} /><button class="small" onclick={() => (input[f.id] = localToday())}>Today</button></div>
            {:else if f.type === 'number'}
              <input id="in-{f.id}" type="number" step="any" min={f.min} max={f.max} placeholder={f.placeholder} value={input[f.id] ?? ''} oninput={(e) => (input[f.id] = e.currentTarget.value)} />
            {:else if f.type === 'select'}
              <select id="in-{f.id}" bind:value={input[f.id]}>
                <option value="">— select —</option>
                {#each f.options ?? [] as o}<option value={o}>{o}</option>{/each}
              </select>
            {:else}
              <input id="in-{f.id}" type="text" placeholder={f.placeholder} bind:value={input[f.id]} />
            {/if}
          {/if}
        </div>
      {/each}
    </div>
  {/if}
</div>

<style>
  .sec-card.inactive { opacity: 0.8; }
  .fields { margin-top: 12px; }
  .req { color: var(--warn); }
  .sign-btn { width: 100%; height: 64px; border-style: dashed; color: var(--accent-text); }
  .sig-preview { display: flex; flex-wrap: wrap; min-width: 0; align-items: center; gap: 8px; border: 1px solid var(--border); border-radius: var(--radius); padding: 6px; }
  .sig-preview img { height: 48px; max-width: 100%; min-width: 0; flex: 1 1 100%; object-fit: contain; object-position: left; }
  .auto-val { padding: 6px 0; }
</style>

<script lang="ts">
  // Copied from pdfsign (web/src/lib/DateInput.svelte).
  // Native date inputs follow the browser's locale, so dates are typed as dd.mm.yyyy text. The
  // native control is only used for its calendar popup.
  import { untrack } from 'svelte';
  import { dotDate, isoToText, textToIso } from './datetime';

  let { value = $bindable(), id, label, min, required = false }: {
    /** `YYYY-MM-DD`, or the text as typed while it is not a valid date. */
    value: string | undefined;
    id?: string;
    label?: string;
    min?: string;
    required?: boolean;
  } = $props();

  const parse = (t: string) => textToIso(t) ?? t.trim();
  let text = $state(isoToText(untrack(() => value) ?? ''));
  let input = $state<HTMLInputElement>();
  let picker = $state<HTMLInputElement>();

  $effect(() => {
    const next = value ?? '';
    if (next !== parse(untrack(() => text))) text = isoToText(next);
  });

  $effect(() => {
    const iso = textToIso(text);
    input?.setCustomValidity(
      text.trim() && !iso ? 'Enter a valid date as dd.mm.yyyy.'
        : iso && min && iso < min ? `Enter ${isoToText(min)} or a later date.` : '');
  });

  function openPicker() {
    if (!picker) return;
    picker.value = textToIso(text) ?? '';
    picker.showPicker();
  }

  function pick() {
    value = picker!.value;
    text = isoToText(value);
  }
</script>

<div class="date-input">
  <input
    bind:this={input}
    {id}
    type="text"
    inputmode="numeric"
    autocomplete="off"
    placeholder="dd.mm.yyyy"
    aria-label={label}
    {required}
    value={text}
    oninput={(e) => {
      dotDate(e);
      text = e.currentTarget.value;
      value = parse(text);
    }}
    onblur={() => (text = isoToText(parse(text)))}
  />
  <input class="picker" type="date" tabindex="-1" aria-hidden="true" {min} bind:this={picker} onchange={pick} />
  <button type="button" aria-label="Open calendar" title="Open calendar" onclick={openPicker}>📅</button>
</div>

<style>
  .date-input { position: relative; display: flex; flex: 1; min-width: 0; }
  .date-input input[type='text'] { padding-right: 40px; }
  .date-input .picker { position: absolute; inset: 0; opacity: 0; pointer-events: none; }
  .date-input button { position: absolute; top: 1px; right: 1px; bottom: 1px; padding: 0 10px; border: 0; background: transparent; }
</style>

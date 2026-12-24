<script lang="ts">
  // Copied from pdfsign (web/src/lib/TimeInput.svelte).
  // Native time inputs show AM/PM in some browser locales, so times are typed as 24-hour text.
  import { untrack } from 'svelte';
  import { textToTime } from './datetime';

  let { value = $bindable(), id, label, required = false }: {
    /** `HH:MM`, or the text as typed while it is not a valid time. */
    value: string;
    id?: string;
    label?: string;
    required?: boolean;
  } = $props();

  const parse = (t: string) => textToTime(t) ?? t.trim();
  let text = $state(untrack(() => value));
  let input = $state<HTMLInputElement>();

  $effect(() => {
    if (value !== parse(untrack(() => text))) text = value;
  });

  $effect(() => {
    input?.setCustomValidity(text.trim() && !textToTime(text) ? 'Enter a valid 24-hour time as hh:mm.' : '');
  });
</script>

<input
  bind:this={input}
  {id}
  type="text"
  inputmode="numeric"
  autocomplete="off"
  placeholder="hh:mm"
  aria-label={label}
  {required}
  bind:value={text}
  oninput={() => (value = parse(text))}
  onblur={() => (text = parse(text))}
/>

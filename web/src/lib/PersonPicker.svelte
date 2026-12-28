<script lang="ts" module>
  import type { PersonListItem } from './api';

  export type PickedPerson = { id: string; name: string } & Partial<Pick<PersonListItem, 'zip' | 'email' | 'discord_accounts' | 'submission_count'>>;

  /** What tells people with the same name apart. */
  export function personDetails(p: PickedPerson) {
    const documents = p.submission_count === undefined ? '' : `${p.submission_count} ${p.submission_count === 1 ? 'document' : 'documents'}`;
    return [p.zip, p.email, ...(p.discord_accounts ?? []).map((d) => d.username || d.discord_id), documents].filter(Boolean).join(' · ');
  }
</script>

<script lang="ts">
  import { admin } from './api';
  import { errorText } from './toast.svelte';

  /** Search field for one person. `exclude` leaves out one id, `query` starts with a search. */
  let { person = $bindable(null), id, exclude, query = '', autofocus = false }: {
    person?: PickedPerson | null; id: string; exclude?: string; query?: string; autofocus?: boolean;
  } = $props();

  const shown = 6;
  // svelte-ignore state_referenced_locally
  let q = $state(query);
  let matches = $state<PickedPerson[] | null>(null);
  let error = $state('');

  $effect(() => {
    const text = q.trim();
    let stale = false;
    matches = null;
    error = '';
    if (person || !text) return;
    const timer = setTimeout(() => {
      // one more than shown, and one for the excluded person
      admin.get<PickedPerson[]>(`/persons?limit=${shown + 2}&q=${encodeURIComponent(text)}`)
        .then((r) => { if (!stale) matches = r.filter((p) => p.id !== exclude); })
        .catch((e) => { if (!stale) error = errorText(e); });
    }, 150);
    return () => { stale = true; clearTimeout(timer); };
  });

  function pickOnly(e: KeyboardEvent) {
    if (e.key !== 'Enter') return;
    e.preventDefault();
    if (matches?.length === 1) person = matches[0];
  }
</script>

{#if person}
  <div class="row"><span class="grow"><b>{person.name}</b> <span class="small muted">{personDetails(person)}</span></span><button type="button" class="small" onclick={() => (person = null)}>Change</button></div>
{:else}
  <!-- svelte-ignore a11y_autofocus -->
  <input {id} bind:value={q} placeholder="Search name, e-mail, zip code or Discord" autocomplete="off" {autofocus} onkeydown={pickOnly} />
  <div aria-live="polite">
    {#if error}
      <p class="error">{error}</p>
    {:else if matches?.length}
      <ul>
        {#each matches.slice(0, shown) as m (m.id)}
          <li><button type="button" class="ghost" onclick={() => (person = m)}>{m.name} <span class="small muted">{personDetails(m)}</span></button></li>
        {/each}
      </ul>
      {#if matches.length > shown}<p class="small muted">More people match. Type more of the name.</p>{/if}
    {:else if matches}
      <p class="small muted" style="margin-top:6px">Nobody {exclude ? 'else ' : ''}found.</p>
    {/if}
  </div>
{/if}

<style>
  ul { list-style: none; margin: 6px 0 0; padding: 0; border: 1px solid var(--border); border-radius: var(--radius); overflow: hidden; }
  li + li { border-top: 1px solid var(--border); }
  li button { width: 100%; justify-content: flex-start; border-radius: 0; text-align: left; white-space: normal; }
</style>

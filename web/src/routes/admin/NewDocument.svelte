<script lang="ts">
  import { admin, type Template } from '../../lib/api';
  import { modal } from '../../lib/modal';
  import { navigate } from '../../lib/router.svelte';
  import { toast, toastError } from '../../lib/toast.svelte';

  /** Picks a person and a template, then opens the document with its signing link. */
  let { person: preset = null, onclose }: { person?: { id: string; name: string } | null; onclose: () => void } = $props();

  type Match = { id: string; name: string; zip?: string | null; email?: string | null };
  const shown = 6;
  // svelte-ignore state_referenced_locally
  let person = $state<Match | null>(preset);
  let q = $state('');
  let matches = $state<Match[] | null>(null);
  let templates = $state<Template[] | null>(null);
  let templateId = $state('');
  let error = $state('');
  let busy = $state(false);

  const fail = (e: unknown) => (error = e instanceof Error ? e.message : String(e));
  admin.get<Template[]>('/templates').then((t) => (templates = t)).catch(fail);

  $effect(() => {
    const query = q.trim();
    let stale = false;
    matches = null;
    if (person || !query) return;
    const timer = setTimeout(() => {
      admin.get<Match[]>(`/persons?limit=${shown + 1}&q=${encodeURIComponent(query)}`)
        .then((r) => { if (!stale) matches = r; })
        .catch((e) => { if (!stale) fail(e); });
    }, 150);
    return () => { stale = true; clearTimeout(timer); };
  });

  async function create(ev: SubmitEvent) {
    ev.preventDefault();
    if (!person || !templateId || busy) return;
    busy = true;
    error = '';
    try {
      const s = await admin.post('/submissions', { template_id: templateId, person_id: person.id });
      toast(s.created ? 'Document created' : 'Opened the existing document');
      navigate(`/admin/submissions/${s.id}`);
    } catch (e) {
      fail(e);
      toastError(e);
      busy = false;
    }
  }
</script>

<dialog class="modal" {@attach modal(() => onclose())} aria-labelledby="new-doc-title">
  <form onsubmit={create}>
    <h2 id="new-doc-title">New document</h2>
    <div class="field">
      {#if person}
        <div class="label">Person</div>
        <div class="row"><b class="grow">{person.name}</b><button type="button" class="small" onclick={() => (person = null)}>Change</button></div>
      {:else}
        <label for="new-doc-person">Person</label>
        <!-- svelte-ignore a11y_autofocus -->
        <input id="new-doc-person" bind:value={q} placeholder="Search name, e-mail or Discord" autocomplete="off" autofocus onkeydown={(e) => { if (e.key === 'Enter') { e.preventDefault(); if (matches?.length === 1) person = matches[0]; } }} />
        <div aria-live="polite">
          {#if matches?.length}
            <ul>
              {#each matches.slice(0, shown) as m (m.id)}
                <li><button type="button" class="ghost" onclick={() => (person = m)}>{m.name} <span class="small muted">{[m.zip, m.email].filter(Boolean).join(' · ')}</span></button></li>
              {/each}
            </ul>
            {#if matches.length > shown}<p class="small muted">More people match. Type more of the name.</p>{/if}
          {:else if matches}
            <p class="small muted" style="margin-top:6px">Nobody found. Add the person under <a href="/admin/persons">People</a> first.</p>
          {/if}
        </div>
      {/if}
    </div>
    <div class="field">
      <label for="new-doc-template">Template</label>
      <select id="new-doc-template" bind:value={templateId} required disabled={!templates}>
        <option value="">— select —</option>
        {#each templates ?? [] as t (t.id)}<option value={t.id}>{t.name}</option>{/each}
      </select>
      {#if templates && !templates.length}<p class="small muted" style="margin-top:6px">Upload a PDF under <a href="/admin/templates">Templates</a> first.</p>{/if}
    </div>
    <p class="small muted">The next page shows the signing link to send. If the person already has an open or valid document for this template, that one opens.</p>
    {#if error}<div class="error" role="alert">{error}</div>{/if}
    <div class="row" style="justify-content:flex-end">
      <button type="button" onclick={onclose}>Cancel</button>
      <button class="primary" type="submit" disabled={!person || !templateId || busy}>{busy ? 'Creating…' : 'Create document'}</button>
    </div>
  </form>
</dialog>

<style>
  .label { font-size: 0.85rem; font-weight: 500; color: var(--muted); margin-bottom: 3px; }
  ul { list-style: none; margin: 6px 0 0; padding: 0; border: 1px solid var(--border); border-radius: var(--radius); overflow: hidden; }
  li + li { border-top: 1px solid var(--border); }
  li button { width: 100%; justify-content: flex-start; border-radius: 0; text-align: left; white-space: normal; }
</style>

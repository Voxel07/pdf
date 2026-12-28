<script lang="ts">
  import { admin, type Template } from '../../lib/api';
  import PersonPicker, { type PickedPerson } from '../../lib/PersonPicker.svelte';
  import { modal } from '../../lib/modal';
  import { navigate } from '../../lib/router.svelte';
  import { toast, toastError } from '../../lib/toast.svelte';

  /** Picks a person and a template, then opens the document with its signing link. */
  let { person: preset = null, onclose }: { person?: { id: string; name: string } | null; onclose: () => void } = $props();

  // svelte-ignore state_referenced_locally
  let person = $state<PickedPerson | null>(preset);
  let templates = $state<Template[] | null>(null);
  let templateId = $state('');
  let error = $state('');
  let busy = $state(false);

  const fail = (e: unknown) => (error = e instanceof Error ? e.message : String(e));
  admin.get<Template[]>('/templates').then((t) => (templates = t)).catch(fail);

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
      <label for="new-doc-person">Person</label>
      <PersonPicker id="new-doc-person" bind:person autofocus />
      {#if !person}<p class="small muted" style="margin-top:6px">Someone new? Add them under <a href="/admin/persons">People</a> first.</p>{/if}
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

<script lang="ts">
  import { admin, type Template, fmtDate } from '../../lib/api';
  import { navigate } from '../../lib/router.svelte';
  import { errorText, toast, toastError } from '../../lib/toast.svelte';

  let list = $state<Template[]>([]);
  let showArchived = $state(false);
  let file = $state<FileList | null>(null);
  let name = $state('');
  let error = $state('');
  let uploading = $state(false);
  // new template based on an existing one
  let all = $state<Template[]>([]);
  let baseId = $state('');
  let copyName = $state('');
  let copying = $state(false);
  let copyError = $state('');
  admin.get<Template[]>('/templates?archived=true').then((t) => (all = t));

  async function copyTemplate(e: SubmitEvent) {
    e.preventDefault();
    if (!baseId) return;
    copying = true;
    copyError = '';
    try {
      const t = await admin.post<Template>(`/templates/${baseId}/duplicate`, { name: copyName || null });
      toast(`Created "${t.name}"`);
      navigate(`/admin/templates/${t.id}`);
    } catch (err) {
      copyError = errorText(err);
      toastError(err);
    } finally {
      copying = false;
    }
  }

  async function load() {
    list = await admin.get(`/templates?archived=${showArchived}`);
  }
  $effect(() => {
    showArchived;
    load();
  });

  async function upload(e: SubmitEvent) {
    e.preventDefault();
    if (!file?.[0]) return;
    uploading = true;
    error = '';
    try {
      const fd = new FormData();
      fd.append('name', name);
      fd.append('file', file[0]);
      const t = await admin.post<Template>('/templates', fd);
      toast(`Uploaded "${t.name}"`);
      navigate(`/admin/templates/${t.id}`);
    } catch (err) {
      error = errorText(err);
      toastError(err);
    } finally {
      uploading = false;
    }
  }
</script>

<div class="row"><h1 class="grow">Templates</h1><label class="inline"><input type="checkbox" bind:checked={showArchived} /> show archived</label></div>

<form class="card" onsubmit={upload}>
  <h2>New template from PDF</h2>
  <div class="row">
    <input type="file" accept="application/pdf" bind:files={file} style="max-width:320px" required />
    <input class="grow" placeholder="Name (optional, defaults to file name)" bind:value={name} style="width:auto;flex:1" />
    <button class="primary" type="submit" disabled={uploading || !file?.length}>{uploading ? 'Uploading…' : 'Upload & edit'}</button>
  </div>
  {#if error}<div class="error">{error}</div>{/if}
</form>

<form class="card" onsubmit={copyTemplate}>
  <h2>New template based on an existing one</h2>
  <p class="small muted">Copies the PDF, fields, sections, description, validity, and category.</p>
  <div class="row">
    <select bind:value={baseId} style="width:auto;max-width:320px" required aria-label="Template to copy">
      <option value="">— template to copy —</option>
      {#each all as t (t.id)}<option value={t.id}>{t.name}{t.archived ? ' (archived)' : ''}</option>{/each}
    </select>
    <input class="grow" placeholder={baseId ? `${all.find((t) => t.id === baseId)?.name ?? ''} (copy)` : 'Name of the new template'} bind:value={copyName} style="width:auto;flex:1" />
    <button class="primary" type="submit" disabled={copying || !baseId}>{copying ? 'Copying…' : 'Copy & edit'}</button>
  </div>
  {#if copyError}<div class="error">{copyError}</div>{/if}
</form>

<div class="card">
  {#if list.length === 0}
    <p class="muted">No templates yet.</p>
  {:else}
    <!-- Keyboard focus lets users scroll wide tables with the arrow keys. -->
    <!-- svelte-ignore a11y_no_noninteractive_tabindex -->
    <div class="table-scroll" role="region" aria-label="Templates table" tabindex="0">
      <table>
        <thead><tr><th>Name</th><th>Slug (API)</th><th>Fields</th><th>Sections</th><th>Valid for</th><th>Documents</th><th>Updated</th></tr></thead>
        <tbody>
          {#each list as t (t.id)}
            <tr>
              <td><a href="/admin/templates/{t.id}"><b>{t.name}</b></a> {#if t.category === 'handout'}<span class="badge accent">Continuous</span>{/if} {#if t.archived}<span class="badge">archived</span>{/if} {#if t.source}<span class="badge accent">imported</span>{/if}</td>
              <td data-label="Slug (API)"><code>{t.slug}</code></td>
              <td data-label="Fields">{t.fields.length}</td>
              <td data-label="Sections">{t.sections.length}</td>
              <td data-label="Valid for">{t.validity_days ? `${t.validity_days} days` : 'forever'}</td>
              <td data-label="Documents"><a href="/admin/submissions?template_id={t.id}">{t.submission_count ?? 0}</a></td>
              <td data-label="Updated" class="muted">{fmtDate(t.updated_at)}</td>
            </tr>
          {/each}
        </tbody>
      </table>
    </div>
  {/if}
</div>

<script lang="ts">
  import { admin, copy, type PersonGroup, type PersonListItem, type Template } from '../../lib/api';
  import ListPagination from '../../lib/ListPagination.svelte';
  import PersonPicker, { personDetails, type PickedPerson } from '../../lib/PersonPicker.svelte';
  import { pagedList, pageSize } from '../../lib/paged-list.svelte';
  import { route } from '../../lib/router.svelte';
  import { isAdmin } from '../../lib/session.svelte';
  import { errorText, toast, toastError } from '../../lib/toast.svelte';

  type SortKey = 'name' | 'discord' | 'documents';
  let sortKey = $state<SortKey>('name');
  let descending = $state(false);
  const people = pagedList<PersonListItem>((p) => p.sort_key);
  let groups = $state<PersonGroup[]>([]);
  let addGroup = $state('');
  let q = $state(route.query.get('q') ?? '');
  let templates = $state<Template[]>([]);
  let openId = $state<string | null>(null);
  let error = $state('');

  // new person
  let newName = $state('');
  let newDiscord = $state('');
  let newEmail = $state('');
  let newZip = $state('');
  // link accounts
  let oldId = $state('');
  let newId = $state('');
  // per person actions
  let addDiscord = $state('');
  let mergeInto = $state<PickedPerson | null>(null);
  let linkTemplate = $state('');
  let createdLink = $state('');
  // on phones the two forms start closed so the list is on the first screen
  const formsOpen = window.matchMedia('(min-width: 641px)').matches;

  admin.get('/templates').then((t) => (templates = t));
  admin.get<PersonGroup[]>('/groups').then((result) => (groups = result)).catch((e) => (error = e.message));

  const path = $derived(`/persons?sort=${sortKey}&desc=${descending}&q=${encodeURIComponent(q)}`);
  $effect(() => {
    const query = path;
    const timer = setTimeout(() => people.load(query), q ? 150 : 0);
    return () => { clearTimeout(timer); people.cancel(); };
  });

  async function run(fn: () => Promise<unknown>, ok?: string) {
    error = '';
    try {
      await fn();
      if (ok) toast(ok);
      people.load(path, false);
    } catch (e) {
      error = errorText(e);
      toastError(e);
    }
  }

  const create = (e: SubmitEvent) => {
    e.preventDefault();
    run(async () => {
      await admin.post('/persons', { name: newName, discord_id: newDiscord || null, email: newEmail || null, zip: newZip || null });
      newName = newDiscord = newEmail = newZip = '';
    }, 'Person created');
  };

  const link = (e: SubmitEvent) => {
    e.preventDefault();
    run(async () => {
      const p = await admin.post('/persons/link-discord', { old_discord_id: oldId, new_discord_id: newId });
      toast(`Linked ${newId} to ${p.name}. All documents are kept.`);
      oldId = newId = '';
    });
  };

  function sortBy(k: SortKey) {
    descending = sortKey === k ? !descending : k === 'documents';
    sortKey = k;
  }

  function toggle(p: PersonListItem) {
    openId = openId === p.id ? null : p.id;
    addGroup = addDiscord = createdLink = '';
    mergeInto = null;
  }

  function merge(p: PersonListItem) {
    const into = mergeInto;
    if (!into || !confirm(`Move all documents and Discord accounts of ${p.name} to ${into.name} (${personDetails(into) || 'no further details'}) and delete the entry of ${p.name} (${personDetails(p)})?`)) return;
    run(async () => { await admin.post('/persons/merge', { from: p.id, into: into.id }); mergeInto = null; }, 'People merged');
  }
</script>

{#snippet sortHeader(key: SortKey, label: string)}
  <th aria-sort={sortKey === key ? (descending ? 'descending' : 'ascending') : 'none'}><button class={['sort', { on: sortKey === key }]} onclick={() => sortBy(key)}>{label}{sortKey === key ? (descending ? ' ▼' : ' ▲') : ''}</button></th>
{/snippet}

<div class="row page-head"><h1 class="grow">People</h1><a class="btn" href="/admin/persons/groups">Groups &amp; requirements</a></div>
{#if error}<div class="error">{error}</div>{/if}

<div class="grid2">
  <details class="card" open={formsOpen}>
    <summary>Add person</summary>
    <form onsubmit={create}>
    <div class="field"><input placeholder="Full name" bind:value={newName} required /></div>
    <div class="grid2">
      <input placeholder="Discord id (optional)" bind:value={newDiscord} />
      <input placeholder="Zip code (optional)" bind:value={newZip} />
    </div>
    <input placeholder="E-mail (optional)" bind:value={newEmail} style="margin-top:10px" /> 
    <button class="primary" type="submit" style="margin-top:10px">Create</button>
    </form>
  </details>
  <details class="card" open={formsOpen}>
    <summary>Lost Discord account?</summary>
    <form onsubmit={link}>
    <p class="small muted">Link a new Discord account to the person of an old one. If the new account already registered itself, both are merged — no documents are lost.</p>
    <div class="grid2">
      <input placeholder="Old Discord id" bind:value={oldId} required />
      <input placeholder="New Discord id" bind:value={newId} required />
    </div>
    <button type="submit" style="margin-top:10px">Link accounts</button>
    </form>
  </details>
</div>

<div class="card" style="margin-top:16px">
  {#if people.error}<div class="error">{people.error} <button class="small" onclick={() => people.load(path)}>Retry</button></div>{/if}
  <input placeholder="Search name, e-mail, zip code, Discord id or username" bind:value={q} />
  <!-- Keyboard focus lets users scroll wide tables with the arrow keys. -->
  <!-- svelte-ignore a11y_no_noninteractive_tabindex -->
  <div class="table-scroll" role="region" aria-label="People table" tabindex="0">
    <table style="margin-top:10px">
      <thead><tr>
        {@render sortHeader('name', 'Name')}
        {@render sortHeader('discord', 'Discord')}
        {@render sortHeader('documents', 'Documents')}
        <th></th>
      </tr></thead>
      <tbody>
        {#each people.items.slice((people.page - 1) * pageSize, people.page * pageSize) as p (p.id)}
          <tr>
            <td><b>{p.name}</b>
              {#each p.groups as group}<span class="badge">{group.name}</span>{/each}
              {#if p.same_name}<span class="badge pending" title="Several people share this name - their zip code tells them apart on general links">same name{p.zip ? '' : ' · no zip!'}</span>{/if}
              <div class="small muted">{[p.zip, p.email].filter(Boolean).join(' · ')}</div></td>
            <td data-label="Discord">{#each p.discord_accounts as d}<div><code>{d.discord_id}</code> <span class="small muted">{d.username ?? ''}</span></div>{:else}<span class="muted">—</span>{/each}</td>
            <td data-label="Documents"><a href="/admin/submissions?person_id={p.id}&person_name={encodeURIComponent(p.name)}" aria-label="View {p.submission_count} documents for {p.name}">{p.submission_count}</a></td>
            <td style="text-align:right"><button class="small" onclick={() => toggle(p)}>{openId === p.id ? 'Close' : 'Manage'}</button></td>
          </tr>
          {#if openId === p.id}
            <tr>
              <td colspan="4" style="background:var(--panel-2)">
                <div class="grid2">
                  <div>
                    <label for="group-{p.id}">Groups</label>
                    {#each p.groups as group}
                      <div class="row small">{group.name}
                        <button class="small ghost" onclick={() => run(() => admin.del(`/groups/${group.id}/members/${p.id}`), 'Group removed')}>Remove</button>
                      </div>
                    {/each}
                    <div class="row" style="margin-bottom:10px">
                      <select id="group-{p.id}" bind:value={addGroup} style="flex:1;width:auto">
                        <option value="">Choose group</option>
                        {#each groups.filter((g) => !p.groups.some((member: PersonGroup) => member.id === g.id)) as g}<option value={g.id}>{g.name}</option>{/each}
                      </select>
                      <button class="small" disabled={!addGroup} onclick={() => run(async () => { await admin.put(`/groups/${addGroup}/members/${p.id}`, {}); addGroup = ''; }, 'Group assigned')}>Assign</button>
                    </div>
                    <label for="nm-{p.id}">Name (second factor for signing links)</label>
                    <div class="row">
                      <input id="nm-{p.id}" bind:value={p.name} style="flex:1;width:auto" />
                      <input placeholder="Zip" bind:value={p.zip} style="width:90px" />
                      <button class="small" onclick={() => run(() => admin.put(`/persons/${p.id}`, { name: p.name, email: p.email, zip: p.zip }), 'Person saved')}>Save</button>
                    </div>
                    <label for="dc-{p.id}" style="margin-top:10px">Discord accounts</label>
                    {#each p.discord_accounts as d}
                      <div class="row small"><code>{d.discord_id}</code> {d.username ?? ''}
                        <button class="small ghost" onclick={() => confirm('Unlink this Discord account?') && run(() => admin.del(`/discord/${d.discord_id}`), 'Discord account unlinked')}>unlink</button>
                      </div>
                    {/each}
                    <div class="row" style="margin-top:4px">
                      <input id="dc-{p.id}" placeholder="Discord id" bind:value={addDiscord} style="flex:1;width:auto" />
                      <button class="small" onclick={() => run(() => admin.post(`/persons/${p.id}/discord`, { discord_id: addDiscord }), 'Discord account linked')}>Link</button>
                    </div>
                  </div>
                  <div>
                    <label for="tl-{p.id}">Create / get signing link</label>
                    <div class="row">
                      <select id="tl-{p.id}" bind:value={linkTemplate} style="flex:1;width:auto">
                        <option value="">— template —</option>
                        {#each templates as t}<option value={t.id}>{t.name}</option>{/each}
                      </select>
                      <button class="small" disabled={!linkTemplate} onclick={() => run(async () => { const s = await admin.post('/submissions', { template_id: linkTemplate, person_id: p.id }); createdLink = s.url; await copy(s.url); })}>Get link</button>
                    </div>
                    {#if createdLink}<input readonly value={createdLink} style="margin-top:6px" />{/if}
                    <label for="mg-{p.id}" style="margin-top:10px">Merge this person into…</label>
                    <PersonPicker id="mg-{p.id}" bind:person={mergeInto} exclude={p.id} query={p.name} />
                    <button class="small" style="margin-top:6px" disabled={!mergeInto} onclick={() => merge(p)}>Merge</button>
                    {#if isAdmin()}<button class="small danger" style="margin-top:14px" onclick={() => confirm(`Delete ${p.name} and ALL their documents?`) && run(() => admin.del(`/persons/${p.id}`), `Deleted ${p.name}`)}>Delete person</button>{/if}
                  </div>
                </div>
              </td>
            </tr>
          {/if}
        {/each}
      </tbody>
    </table>
  </div>
  {#if !people.items.length && !people.loading && !people.error}<p class="muted">No people found.</p>{/if}
  <ListPagination page={people.page} count={people.items.length} loading={people.loading} hasMore={people.hasMore} change={people.changePage} />
</div>

<style>
  details.card { margin: 0; }
  summary { cursor: pointer; font-weight: 600; }
  details form { margin-top: 10px; }
  @media (max-width: 640px) { details.card { padding: 6px 18px; } summary { display: list-item; align-content: center; } details[open] { padding-bottom: 18px; } }
</style>

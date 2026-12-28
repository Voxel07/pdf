<script lang="ts">
  import { admin, copy, fmtDate, fmtDateTime, type ApiKey } from '../../lib/api';
  import { session, isAdmin } from '../../lib/session.svelte';
  import ExportPanel from './ExportPanel.svelte';
  import { attempt, errorText, toast, toastError } from '../../lib/toast.svelte';

  let keys = $state<ApiKey[]>([]);
  let users = $state<any[]>([]);
  let keyName = $state('discord-bot');
  let keyAccess = $state<ApiKey['access']>('full');
  let keyDays = $state('');
  let newKey = $state('');
  let confirmation = $state('');
  let resetting = $state(false);
  let resetError = $state('');
  let sessionError = $state('');
  let revokingUser = $state('');

  async function resetData(e: SubmitEvent) {
    e.preventDefault();
    if (confirmation !== 'DELETE ALL DATA' || resetting) return;
    resetting = true;
    resetError = '';
    try {
      await admin.del('/data', { confirmation });
      location.replace('/admin');
    } catch (err) {
      resetError = errorText(err);
      toastError(err);
      resetting = false;
    }
  }

  async function load() {
    if (!isAdmin()) return;
    keys = await admin.get('/api-keys');
    users = await admin.get('/users');
  }
  load().catch(toastError);

  async function revokeSessions(id: string) {
    if (revokingUser || !confirm('Revoke all active sessions for this user?')) return;
    revokingUser = id;
    sessionError = '';
    try {
      const { revoked } = await admin.del<{ revoked: number }>(`/users/${id}/sessions`);
      if (id === session.user?.id) {
        location.replace('/auth/logout');
        return;
      }
      toast(`Revoked ${revoked} session(s)`);
    } catch (error) {
      sessionError = errorText(error);
      toastError(error);
    } finally {
      revokingUser = '';
    }
  }

  async function create(e: SubmitEvent) {
    e.preventDefault();
    await attempt(async () => {
      newKey = (await admin.post('/api-keys', { name: keyName, access: keyAccess, expires_days: keyDays ? +keyDays : null })).key;
      await load();
    }, 'Token created');
  }
</script>

<h1>API & export</h1>

{#if isAdmin()}
  <div class="card">
    <h2>API tokens</h2>
    <p class="muted">Bots and integrations authenticate with <code>Authorization: Bearer &lt;token&gt;</code> against <code>{session.publicUrl}/api/v1</code>. Tokens are stored hashed and shown only once.</p>
    <form class="row" onsubmit={create}>
      <input class="grow" style="flex:1;width:auto" bind:value={keyName} placeholder="Token name" aria-label="Token name" required />
      <select bind:value={keyAccess} style="width:auto" aria-label="Access">
        <option value="full">Full access</option>
        <option value="status">Document status only</option>
      </select>
      <select bind:value={keyDays} style="width:auto" aria-label="Expiry">
        <option value="">Never expires</option>
        <option value="30">Expires in 30 days</option>
        <option value="90">Expires in 90 days</option>
        <option value="365">Expires in 1 year</option>
      </select>
      <button class="primary" type="submit">Generate token</button>
    </form>
    <p class="small muted" style="margin-top:8px">The Discord bot needs full access: it can read people, signing links and signed documents. <b>Document status only</b> can look up whether a Discord account has a valid document, and nothing else.</p>
    {#if newKey}
      <div class="success">New token (shown only once): <code>{newKey}</code> <button class="small" onclick={() => copy(newKey, 'Token')}>Copy</button></div>
    {/if}
    <!-- Keyboard focus lets users scroll wide tables with the arrow keys. -->
    <!-- svelte-ignore a11y_no_noninteractive_tabindex -->
    <div class="table-scroll" role="region" aria-label="API tokens table" tabindex="0">
      <table style="margin-top:10px">
        <thead><tr><th>Name</th><th>Access</th><th>Created by</th><th>Created</th><th>Last used</th><th>Expires</th><th></th></tr></thead>
        <tbody>
          {#each keys as k (k.id)}
            <tr><td>{k.name}</td><td data-label="Access">{k.access === 'full' ? 'Full' : 'Status only'}</td><td data-label="Created by">{k.created_by ?? '—'}</td><td data-label="Created">{fmtDateTime(k.created_at)}</td><td data-label="Last used">{fmtDateTime(k.last_used_at)}</td>
              <td data-label="Expires">{#if k.expires_at && new Date(k.expires_at) <= new Date()}<span class="badge expired">expired</span>{:else}{k.expires_at ? fmtDate(k.expires_at) : 'never'}{/if}</td>
              <td style="text-align:right"><button class="small danger" onclick={async () => { if (confirm('Revoke this token?') && (await attempt(() => admin.del(`/api-keys/${k.id}`), 'Token revoked'))) await load(); }}>Revoke</button></td></tr>
          {:else}
            <tr><td colspan="7" class="muted">No tokens yet.</td></tr>
          {/each}
        </tbody>
      </table>
    </div>
  </div>
{/if}

<ExportPanel showDir />

{#if isAdmin()}
  <div class="card">
    <h2>Users</h2>
    <p class="muted">Sessions last 15 minutes. Remove group access in authentik and revoke sessions here to end access immediately.</p>
    {#if sessionError}<div class="error" role="alert">{sessionError}</div>{/if}
    <!-- Keyboard focus lets users scroll wide tables with the arrow keys. -->
    <!-- svelte-ignore a11y_no_noninteractive_tabindex -->
    <div class="table-scroll" role="region" aria-label="Users table" tabindex="0">
      <table>
        <thead><tr><th>User</th><th>E-mail</th><th>Role</th><th>Last login</th><th>Sessions</th></tr></thead>
        <tbody>
          {#each users as u (u.id)}
            <tr><td><b>{u.name}</b> <span class="muted small">{u.username}</span></td><td data-label="E-mail">{u.email ?? '—'}</td><td data-label="Role"><span class="badge accent">{u.role}</span></td><td data-label="Last login">{fmtDateTime(u.last_login_at)}</td>
              <td><button class="small danger" disabled={!!revokingUser} onclick={() => revokeSessions(u.id)}>{revokingUser === u.id ? 'Revoking…' : 'Revoke sessions'}</button></td></tr>
          {/each}
        </tbody>
      </table>
    </div>
  </div>
{/if}

<div class="card">
  <h2>Bot API quick reference</h2>
  <pre class="small">GET  /api/v1/templates
GET  /api/v1/persons/:discord_id/status?template=:slug   → {'{'} registered, valid, valid_until, submission {'}'}
PUT  /api/v1/persons/:discord_id   {'{'} name, username {'}'}
POST /api/v1/links   {'{'} template, discord_id, name?, username?, force_new? {'}'}  → {'{'} url, status, valid, created {'}'}
POST /api/v1/persons/link   {'{'} old_discord_id, new_discord_id {'}'}
GET  /api/v1/submissions/:id/pdf</pre>
</div>

{#if isAdmin()}
  <form class="card" onsubmit={resetData}>
    <h2>Delete all signing data</h2>
    <p>Permanently delete all templates, source PDFs, submissions, signatures, people, links, and activity. This also clears settings and API tokens and signs everyone out.</p>
    <p class="muted small">Backups, exports, and downloaded copies are kept. You can delete backup archives separately under Backups.</p>
    <label for="confirm-reset">Type <b>DELETE ALL DATA</b> to confirm.</label>
    <div class="row">
      <input id="confirm-reset" style="max-width:240px" bind:value={confirmation} autocomplete="off" disabled={resetting} />
      <button type="submit" class="danger" disabled={resetting || confirmation !== 'DELETE ALL DATA'}>{resetting ? 'Deleting…' : 'Delete all signing data'}</button>
    </div>
    {#if resetError}<div class="error" role="alert">{resetError}</div>{/if}
  </form>
{/if}

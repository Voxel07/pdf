<script lang="ts">
  import { onMount } from 'svelte';
  import { admin, fmtDateTime, type ActivityEntry } from '../../lib/api';
  import ActivityList from './ActivityList.svelte';
  import { attempt } from '../../lib/toast.svelte';

  type Connection = {
    status: 'connected' | 'unavailable' | 'disabled';
    detail: string | null;
    checked_at: string;
  };

  const labels = { connected: 'Connected', unavailable: 'Unavailable', disabled: 'Disabled' };
  let data = $state<{ calendar: Connection; entries: ActivityEntry[] }>();
  let checking = $state(false);
  let error = $state('');

  async function refresh() {
    checking = true;
    error = '';
    try {
      data = await admin.get('/status');
    } catch (err) {
      error = (err as Error).message;
      throw err;
    } finally {
      checking = false;
    }
  }

  onMount(() => { refresh().catch(() => {}); });
</script>

<div class="row">
  <h1 class="grow">Status</h1>
  <button onclick={() => attempt(refresh, 'Status refreshed')} disabled={checking}>{checking ? 'Checking…' : 'Refresh'}</button>
</div>

{#if error}<p class="error" role="alert">{error}</p>{/if}
{#if data}
  <section class="card">
    <div class="row">
      <h2 class="grow" style="margin:0">Calendar API</h2>
      <span class={['badge', { revoked: data.calendar.status === 'unavailable' }]}>{labels[data.calendar.status]}</span>
    </div>
    {#if data.calendar.detail}<p>{data.calendar.detail}</p>{/if}
    <p class="small muted">Last checked {fmtDateTime(data.calendar.checked_at)}</p>
  </section>

  <section class="card">
    <h2>Recent connection errors</h2>
    <ActivityList entries={data.entries} compact />
  </section>
{/if}

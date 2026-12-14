<script lang="ts">
  import { pageSize } from './paged-list.svelte';
  let { page, count, loading, hasMore = false, change }: {
    page: number; count: number; loading: boolean; hasMore?: boolean; change: (page: number) => void;
  } = $props();
  const pages = $derived(Math.max(1, Math.ceil(count / pageSize)));
</script>

<div class="row pager" aria-label="Pagination">
  <span class="small muted grow" role="status">
    {#if count}{(page - 1) * pageSize + 1}–{Math.min(page * pageSize, count)} of {count}{hasMore || loading ? '+' : ''}{/if}
    {#if loading}{count ? ' · Loading…' : 'Loading…'}{/if}
  </span>
  {#if pages > 1 || page > 1 || hasMore}
    <button class="small" disabled={loading || page <= 1} onclick={() => change(page - 1)}>Previous</button>
    <button class="small" disabled={loading || (page >= pages && !hasMore)} onclick={() => change(page + 1)}>Next</button>
  {/if}
</div>

<style>.pager { margin-top: 12px; }</style>

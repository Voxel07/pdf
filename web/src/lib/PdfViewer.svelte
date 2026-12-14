<script lang="ts">
  import type { Snippet } from 'svelte';
  import type { PdfDoc } from './pdf';
  import PdfPage from './PdfPage.svelte';

  interface PageInfo {
    index: number;
    widthPt: number;
    heightPt: number;
  }

  let { doc, overlay }: { doc: PdfDoc; overlay?: Snippet<[PageInfo]> } = $props();

  let pages = $state<PageInfo[]>([]);
  let loadFailed = $state(false);
  let container: HTMLDivElement;
  let width = $state(0);

  $effect(() => {
    const d = doc;
    let active = true;
    pages = [];
    loadFailed = false;
    (async () => {
      const list: PageInfo[] = [];
      for (let i = 0; i < d.numPages; i++) {
        const p = await d.getPage(i + 1);
        if (!active) return;
        const vp = p.getViewport({ scale: 1 });
        list.push({ index: i, widthPt: vp.width, heightPt: vp.height });
      }
      pages = list;
    })().catch(() => {
      if (active) loadFailed = true;
    });
    return () => { active = false; };
  });

  $effect(() => {
    const ro = new ResizeObserver((entries) => {
      const w = Math.round(entries[0].contentRect.width);
      if (Math.abs(w - width) > 4) width = w;
    });
    ro.observe(container);
    return () => ro.disconnect();
  });
</script>

<div class="viewer" bind:this={container}>
  {#if loadFailed}<p class="error" role="alert">The PDF could not be displayed.</p>{/if}
  {#each pages as info (info.index)}
    <PdfPage {doc} {info} {width} {overlay} />
  {/each}
</div>

<style>
  .viewer { display: flex; flex-direction: column; gap: 16px; width: 100%; }
</style>

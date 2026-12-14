<script lang="ts">
  import type { PDFPageProxy, RenderTask } from 'pdfjs-dist';
  import type { Snippet } from 'svelte';
  import type { PdfDoc } from './pdf';

  interface PageInfo { index: number; widthPt: number; heightPt: number }
  let { doc, info, width, overlay }: {
    doc: PdfDoc; info: PageInfo; width: number; overlay?: Snippet<[PageInfo]>;
  } = $props();
  let element: HTMLDivElement;
  let canvas: HTMLCanvasElement;
  let near = $state(false);
  let failed = $state(false);
  let rendering = Promise.resolve();

  $effect(() => {
    const observer = new IntersectionObserver(([entry]) => { near = entry.isIntersecting; }, { rootMargin: '800px 0px' });
    observer.observe(element);
    return () => observer.disconnect();
  });

  $effect(() => {
    const d = doc, pageInfo = info, renderWidth = width;
    if (!near || !renderWidth) {
      // The page box and overlay remain at exactly the same normalized coordinates.
      canvas.width = canvas.height = 0;
      return;
    }
    let active = true;
    let task: RenderTask | undefined;
    let page: PDFPageProxy | undefined;
    const timer = setTimeout(() => {
      const previous = rendering;
      rendering = (async () => {
        // Cancellation is asynchronous: wait before reusing this canvas on resize.
        await previous;
        if (!active) return;
        try {
          page = await d.getPage(pageInfo.index + 1);
          if (!active) return;
          const dpr = Math.min(window.devicePixelRatio || 1, 2.5);
          const viewport = page.getViewport({ scale: (renderWidth / pageInfo.widthPt) * dpr });
          canvas.width = Math.floor(viewport.width);
          canvas.height = Math.floor(viewport.height);
          task = page.render({ canvas, viewport });
          await task.promise;
          if (active) failed = false;
        } catch {
          if (active) failed = true;
        } finally {
          task = undefined;
          if (!active) page?.cleanup();
        }
      })();
    }, 80);
    return () => {
      active = false;
      clearTimeout(timer);
      task?.cancel();
      page?.cleanup();
      canvas.width = canvas.height = 0;
    };
  });
</script>

<div class="page" role="group" aria-label="Page {info.index + 1} of {doc.numPages}" bind:this={element} style:aspect-ratio="{info.widthPt} / {info.heightPt}" data-page={info.index}>
  <canvas aria-hidden="true" bind:this={canvas} width="0" height="0"></canvas>
  {#if failed}
    <p class="error page-error" role="alert">Page {info.index + 1} could not be displayed.</p>
  {:else}
    <div class="overlay">{@render overlay?.(info)}</div>
  {/if}
</div>

<style>
  .page {
    position: relative; width: 100%; background: white;
    box-shadow: 0 1px 4px rgba(0, 0, 0, 0.15); container-type: inline-size;
  }
  canvas { position: absolute; inset: 0; width: 100%; height: 100%; }
  .overlay { position: absolute; inset: 0; }
  .page-error { position: absolute; inset: 0; display: grid; place-items: center; margin: 0; }
</style>

<script lang="ts">
  import { fly } from 'svelte/transition';
  import { dismissToast, raiseToasts, toasts, type Toast } from './toast.svelte';

  let region: HTMLDivElement;
  let shown = 0;
  const reducedMotion = matchMedia('(prefers-reduced-motion: reduce)').matches;

  $effect(() => {
    const newest = toasts.at(-1)?.id ?? 0;
    if (newest > shown) raiseToasts();
    else if (!toasts.length && region.matches(':popover-open')) region.hidePopover();
    shown = Math.max(shown, newest);
  });

  /** Hides the alert after a while, but not while it is pointed at or focused. */
  const autoHide = (t: Toast) => (element: HTMLElement) => {
    let timer: ReturnType<typeof setTimeout>;
    const stop = () => clearTimeout(timer);
    const start = () => { stop(); timer = setTimeout(() => dismissToast(t.id), t.kind === 'error' ? 9000 : 4500); };
    const events = [['pointerenter', stop], ['pointerleave', start], ['focusin', stop], ['focusout', start]] as const;
    for (const [name, handler] of events) element.addEventListener(name, handler);
    start();
    return () => {
      stop();
      for (const [name, handler] of events) element.removeEventListener(name, handler);
    };
  };
</script>

<div class="toasts" id="toasts" popover="manual" bind:this={region}>
  {#each toasts as t (t.id)}
    <div class={['toast', t.kind]} role={t.kind === 'error' ? 'alert' : 'status'} in:fly={{ x: 16, duration: reducedMotion ? 0 : 180 }} {@attach autoHide(t)}>
      <span class="icon" aria-hidden="true">{t.kind === 'error' ? '!' : '✓'}</span>
      <span class="text">{t.text}</span>
      <button class="ghost small" aria-label="Dismiss" onclick={() => dismissToast(t.id)}>✕</button>
    </div>
  {/each}
</div>

<style>
  .toasts { position: fixed; inset: 14px 14px auto auto; width: min(380px, calc(100vw - 28px)); margin: 0; padding: 0; border: 0; background: transparent; overflow: visible; color: var(--text); }
  .toast {
    display: flex; align-items: flex-start; gap: 10px; margin-bottom: 8px; padding: 10px 8px 10px 12px;
    background: var(--panel); border: 1px solid var(--border); border-left: 4px solid var(--ok); border-radius: var(--radius);
    box-shadow: 0 8px 28px rgba(0, 0, 0, 0.28); font-size: 0.93rem;
  }
  .toast.error { border-left-color: var(--danger); margin-top: 0; color: inherit; }
  .icon { font-weight: 700; color: var(--ok); }
  .error .icon { color: var(--danger); }
  .text { flex: 1; min-width: 0; overflow-wrap: anywhere; }
  .toast button { padding: 0 6px; min-width: 0; min-height: 0; }
</style>

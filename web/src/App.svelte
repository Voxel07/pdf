<script lang="ts">
  import { route } from './lib/router.svelte';
  import Toasts from './lib/Toasts.svelte';

  // a personal link token, or the `qr-` handle of a session opened through a general link
  const signToken = $derived(/^\/s\/((?:qr-)?[A-Za-z0-9]+)\/?$/.exec(route.path)?.[1]);
  const linkToken = $derived(/^\/p\/([A-Za-z0-9]+)\/?$/.exec(route.path)?.[1]);
  // Derived promises remain stable while navigating within the same route family.
  const signRoute = $derived(signToken ? import('./routes/Sign.svelte') : null);
  const publicRoute = $derived(linkToken ? import('./routes/PublicLink.svelte') : null);
  // where the sign-in tab of the "session has ended" dialog arrives
  const signedInRoute = $derived(route.path === '/admin/signed-in' ? import('./routes/admin/SignedIn.svelte') : null);
  const inAdmin = $derived(route.path.startsWith('/admin') && !signedInRoute);
  const adminRoute = $derived(inAdmin ? import('./routes/admin/AdminApp.svelte') : null);
</script>

<Toasts />

{#if signToken}
  {#await signRoute}
    <p class="muted" style="padding:40px">Loading…</p>
  {:then module}
    {#if module}{#key signToken}<module.default token={signToken} />{/key}{/if}
  {:catch}
    <p class="error" role="alert">The signing page could not be loaded. Please reload.</p>
  {/await}
{:else if linkToken}
  {#await publicRoute}
    <p class="muted" style="padding:40px">Loading…</p>
  {:then module}
    {#if module}{#key linkToken}<module.default token={linkToken} />{/key}{/if}
  {:catch}
    <p class="error" role="alert">The name page could not be loaded. Please reload.</p>
  {/await}
{:else if signedInRoute}
  {#await signedInRoute then module}<module.default />{/await}
{:else if route.path.startsWith('/admin')}
  {#await adminRoute}
    <p class="muted" style="padding:40px">Loading…</p>
  {:then module}
    {#if module}<module.default />{/if}
  {:catch}
    <p class="error" role="alert">The admin page could not be loaded. Please reload.</p>
  {/await}
{:else}
  <div style="max-width:560px;margin:80px auto;padding:0 16px">
    <div class="card">
      <h1>Not found</h1>
      <p class="muted">If you received a signing link, please open it exactly as sent to you.</p>
    </div>
  </div>
{/if}

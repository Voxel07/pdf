<script lang="ts">
  import { onMount } from 'svelte';
  import { modal } from './modal';
  import { checkLogin, dismissLogin, onLogin, openLogin, relogin } from './relogin.svelte';

  onMount(() => onLogin(checkLogin));
</script>

<!-- the sign-in tab reports back; coming back to this tab also checks -->
<svelte:window onfocus={checkLogin} />

<!-- keys pressed here must not reach the page's own shortcuts (Delete removes a field) -->
<dialog class="modal" style="width:min(460px,100%)" {@attach modal(() => dismissLogin())} aria-labelledby="relogin-title" onkeydown={(e) => e.stopPropagation()}>
  <h2 id="relogin-title">Your session has ended</h2>
  <p>Sign in again to continue. This page stays open and your changes are kept.</p>
  {#if relogin.blocked}<p class="error" role="alert">The browser blocked the sign-in tab. Allow pop-ups for this site and try again.</p>{/if}
  <div class="row">
    <span class="spacer"></span>
    <button onclick={dismissLogin}>Not now</button>
    <button class="primary" onclick={openLogin}>Sign in (new tab)</button>
  </div>
</dialog>

<script lang="ts">
  import { announceLogin } from '../../lib/relogin.svelte';

  // opened by the "session has ended" dialog of another tab
  announceLogin();
  window.close();
</script>

<div style="max-width:560px;margin:80px auto;padding:0 16px">
  <div class="card">
    <h1>You are signed in</h1>
    <p class="muted">You can close this tab and go back to your work.</p>
  </div>
</div>

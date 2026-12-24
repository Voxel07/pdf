<script lang="ts">
  import { admin } from '../../lib/api';
  import { relogin } from '../../lib/relogin.svelte';
  import { route } from '../../lib/router.svelte';
  import SessionExpired from '../../lib/SessionExpired.svelte';
  import { session, isAdmin } from '../../lib/session.svelte';
  import Dashboard from './Dashboard.svelte';
  import Templates from './Templates.svelte';
  import TemplateEditor from './TemplateEditor.svelte';
  import Submissions from './Submissions.svelte';
  import SubmissionDetail from './SubmissionDetail.svelte';
  import Persons from './Persons.svelte';
  import Groups from './Groups.svelte';
  import Import from './Import.svelte';
  import Settings from './Settings.svelte';
  import Backups from './Backups.svelte';
  import Activity from './Activity.svelte';
  import Status from './Status.svelte';
  import { theme, nextTheme } from '../../lib/theme.svelte';

  let error = $state('');
  let menuOpen = $state(false); // below 1280px the links are behind a Menu button

  admin
    .get('/me')
    .then((m) => {
      session.user = m.user;
      session.exportDir = m.export_dir ?? '';
      session.publicUrl = m.public_url;
      session.version = m.version;
    })
    .catch((e) => (error = e instanceof Error ? e.message : String(e)));

  const nav = [
    ['/admin', 'Dashboard'],
    ['/admin/templates', 'Templates'],
    ['/admin/submissions', 'Documents'],
    ['/admin/persons', 'People'],
    ['/admin/import', 'DocuSeal import', 'admin'],
    ['/admin/settings', 'API & export'],
    ['/admin/backups', 'Backups', 'admin'],
    ['/admin/status', 'Status'],
  ];
  const sub = $derived(route.path.replace(/\/$/, ''));
  const editorId = $derived(/^\/admin\/templates\/([^/]+)$/.exec(sub)?.[1]);
  const submissionId = $derived(/^\/admin\/submissions\/([^/]+)$/.exec(sub)?.[1]);
</script>

{#if !session.user}
  <p class="muted" style="padding:40px">{error || 'Loading…'}</p>
{:else}
  <div class={['shell', { wide: !!editorId }]}>
    <nav class={{ open: menuOpen }} aria-label="Admin navigation">
      <div class="logo" title="version {session.version}">✍️ pdfsign <span class="ver">{session.version}</span></div>
      <button class="menu" aria-expanded={menuOpen} aria-controls="admin-menu" onclick={() => (menuOpen = !menuOpen)}>{menuOpen ? '✕ Close' : '☰ Menu'}</button>
      <div class="links" id="admin-menu">
        {#each nav.filter((n) => n[2] !== 'admin' || isAdmin()) as [href, label]}
          <a {href} class={{ active: href === '/admin' ? sub === '/admin' : sub.startsWith(href) }} onclick={() => (menuOpen = false)}>{label}</a>
        {/each}
      </div>
      <span class="spacer"></span>
      <a href="/admin/activity" class={['bell', { active: sub === '/admin/activity' }]} aria-label="Activity log" title="Activity log" onclick={() => (menuOpen = false)}>
        <svg width="19" height="19" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
          <path d="M18 8a6 6 0 0 0-12 0c0 7-3 8-3 9h18c0-1-3-2-3-9ZM10 20a2.2 2.2 0 0 0 4 0"/>
        </svg>
      </a>
      <div class="user">
      <span class="small muted">{session.user.name || session.user.username} · <span class="badge accent">{session.user.role}</span></span>
      <button class="small ghost" onclick={nextTheme} title="Theme: {theme.choice} (click to change)" aria-label="Change theme, currently {theme.choice}">{theme.choice === 'dark' ? '🌙' : theme.choice === 'light' ? '☀️' : '🖥️'}</button>
      <a class="btn small" href="/auth/logout" data-external>Log out</a>
      </div>
    </nav>
    <div class="content">
      {#if editorId}
        {#key editorId}<TemplateEditor id={editorId} />{/key}
      {:else if submissionId}
        {#key submissionId}<SubmissionDetail id={submissionId} />{/key}
      {:else if sub === '/admin/templates'}
        <Templates />
      {:else if sub === '/admin/submissions'}
        {#key route.query.toString()}<Submissions />{/key}
      {:else if sub === '/admin/persons'}
        {#key route.query.toString()}<Persons />{/key}
      {:else if sub === '/admin/persons/groups'}
        <Groups />
      {:else if sub === '/admin/activity'}
        <Activity />
      {:else if sub === '/admin/status'}
        <Status />
      {:else if sub === '/admin/import' && isAdmin()}
        <Import />
      {:else if sub === '/admin/backups' && isAdmin()}
        <Backups />
      {:else if sub === '/admin/settings'}
        <Settings />
      {:else}
        <Dashboard />
      {/if}
    </div>
  </div>
{/if}
{#if relogin.open}<SessionExpired />{/if}

<style>
  nav { display: flex; align-items: center; gap: 4px; background: var(--panel); border-bottom: 1px solid var(--border); padding: 8px 18px; flex-wrap: wrap; position: sticky; top: 0; z-index: 20; }
  .logo { font-weight: 700; margin-right: 18px; }
  .ver { font-weight: 400; font-size: 0.75rem; color: var(--muted); }
  nav a { padding: 6px 12px; border-radius: 6px; color: var(--text); font-weight: 500; font-size: 0.93rem; }
  nav a:hover { background: var(--hover); text-decoration: none; }
  nav a.active { background: var(--accent-soft); color: var(--accent-text); }
  nav a.bell { display:inline-flex; align-items:center; padding:7px; }
  .content { max-width: 1150px; margin: 0 auto; padding: 22px 18px 60px; }
  .shell { min-width: 0; }
  .content { min-width: 0; }
  .wide .content { max-width: none; padding: 14px; }
  .links, .user { display: contents; }
  .menu { display: none; }
  @media (max-width: 1279px) {
    nav { padding: 6px 10px; max-height: 100dvh; overflow-y: auto; }
    .spacer { order: 1; }
    nav a.bell { order: 2; justify-content: center; }
    .menu { display: inline-flex; order: 3; }
    .links, .user { display: none; width: 100%; }
    .open .links { display: grid; grid-template-columns: repeat(auto-fill, minmax(150px, 1fr)); gap: 4px; order: 4; padding-top: 8px; }
    .open .links a { padding: 10px 12px; }
    .open .user { display: flex; align-items: center; gap: 8px; order: 5; border-top: 1px solid var(--border); margin-top: 4px; padding-top: 8px; }
    .user > span:first-child { flex: 1; }
  }
  @media (max-width: 640px) { .content { padding: 16px 10px 40px; } .wide .content { padding: 10px; } }
</style>

<script lang="ts">
  import { onMount, tick } from 'svelte';
  import { request, SignInRequired } from './lib/api';
  import { dateKey, groupEventsByDay, isoFromInput, localDate, localInput, monthDays, moveDay } from './lib/dates';
  import type { CalendarEvent, CalendarInfo, EventInput, UiSessionInfo } from './lib/events';
  import Snackbar from './lib/Snackbar.svelte';
  import { nextTheme, theme } from './lib/theme.svelte';

  const SELECTED_KEY = 'diy-calendar-selected';
  const EVENT_LINK_KEY = 'diy-calendar-event-link';
  const today = dateKey(new Date());
  const monthLabel = new Intl.DateTimeFormat(undefined, { month: 'long', year: 'numeric' });
  const dayLabel = new Intl.DateTimeFormat(undefined, { weekday: 'long', month: 'long', day: 'numeric' });
  const shortDay = new Intl.DateTimeFormat(undefined, { month: 'short', day: 'numeric' });
  const eventTime = new Intl.DateTimeFormat(undefined, { hour: 'numeric', minute: '2-digit' });
  // Dates follow the browser locale; action text remains English. Start with a known Monday.
  const weekdayLabel = new Intl.DateTimeFormat(undefined, { weekday: 'short' });
  const weekdays = Array.from({ length: 7 }, (_, index) => weekdayLabel.format(new Date(2026, 0, 5 + index)));
  const timeZone = Intl.DateTimeFormat().resolvedOptions().timeZone;

  let phase = $state<'loading' | 'signed-out' | 'unavailable' | 'ready'>('loading');
  let session = $state<UiSessionInfo>();
  let calendarId = $state('');
  let current = $derived<CalendarInfo | undefined>(session?.calendars.find((calendar) => calendar.id === calendarId));
  let writable = $derived(Boolean(current?.writable));
  let month = $state(new Date(new Date().getFullYear(), new Date().getMonth(), 1));
  let selectedDay = $state(today);
  let events = $state<CalendarEvent[]>([]);
  let loadError = $state('');
  let eventsLoading = $state(false);
  let dayKeys = $derived(monthDays(month));
  let groupedEvents = $derived(groupEventsByDay(events, dayKeys));
  let visibleDays = $derived(dayKeys.map((day) => ({
    key: day,
    inMonth: localDate(day).getMonth() === month.getMonth(),
    events: groupedEvents.get(day) ?? [],
  })));
  let agenda = $derived(groupedEvents.get(selectedDay) ?? []);
  let issuedFeedUrl = $state('');
  let feedCreatedAt = $state<string | null>(null);
  let feedBusy = $state(false);
  let feedError = $state('');
  let feedConfirm = $state<'rotate' | 'revoke'>();
  let feedUrl = $derived(issuedFeedUrl || (current?.feed_url ? new URL(current.feed_url, window.location.origin).href : ''));
  let loadVersion = 0;

  // Pressing on a day and dragging across others selects a range for a new multi-day event.
  let grid = $state<HTMLDivElement>();
  let drag = $state<{ pointerId: number; anchor: string; current: string }>();
  let range = $derived(drag
    ? (drag.anchor <= drag.current ? [drag.anchor, drag.current] : [drag.current, drag.anchor])
    : undefined);

  let editor = $state<HTMLDialogElement>();
  let subscription = $state<HTMLDialogElement>();
  let manager = $state<HTMLDialogElement>();
  let tokenDialog = $state<HTMLDialogElement>();
  let feedInput = $state<HTMLInputElement>();
  let editing = $state<CalendarEvent>();
  let form = $state({ title: '', location: '', description: '', allDay: false, start: '', end: '' });
  let saving = $state(false);
  let editorError = $state('');
  let confirmation = $state<'delete' | 'cancel'>();
  let createRequest = $state<{ body: string; key: string; calendar: string }>();
  let copied = $state(false);
  let toast = $state<{ id: number; message: string }>();
  let toastId = 0;

  let newCalendarName = $state('');
  let newCalendarShared = $state(false);
  let renaming = $state<{ id: string; name: string }>();
  let removing = $state<string>();
  let managerError = $state('');
  let managerBusy = $state(false);
  let tokenCalendar = $state<CalendarInfo>();
  let tokenCreatedAt = $state<string | null>(null);
  let apiToken = $state('');
  let tokenInput = $state<HTMLInputElement>();
  let tokenAction = $state<'rotate' | 'revoke'>();

  onMount(() => { void loadSession(); });

  // Pointer-only shortcut: keyboard users reach the same actions through the day and New event buttons.
  $effect(() => {
    const element = grid;
    if (!element) return;
    const cancel = () => { drag = undefined; };
    element.addEventListener('pointerdown', pointerDown);
    element.addEventListener('pointermove', pointerMove);
    element.addEventListener('pointerup', pointerUp);
    element.addEventListener('pointercancel', cancel);
    return () => {
      element.removeEventListener('pointerdown', pointerDown);
      element.removeEventListener('pointermove', pointerMove);
      element.removeEventListener('pointerup', pointerUp);
      element.removeEventListener('pointercancel', cancel);
    };
  });

  function notify(message: string) {
    toast = { id: ++toastId, message };
  }

  function handle(error: unknown) {
    if (error instanceof SignInRequired) {
      phase = error.available ? 'signed-out' : 'unavailable';
      session = undefined;
      editor?.close();
      subscription?.close();
      tokenDialog?.close();
      manager?.close();
      return true;
    }
    return false;
  }

  async function loadSession() {
    try {
      const link = new URLSearchParams(location.search || sessionStorage.getItem(EVENT_LINK_KEY) || '');
      const linkedCalendar = link.get('calendar');
      if (location.search && linkedCalendar === 'shared') sessionStorage.setItem(EVENT_LINK_KEY, location.search);
      session = await request<UiSessionInfo>('/session');
      phase = 'ready';
      sessionStorage.removeItem(EVENT_LINK_KEY);
      const saved = linkedCalendar === 'shared' ? linkedCalendar : localStorage.getItem(SELECTED_KEY);
      const fallback = session.calendars.find((calendar) => calendar.personal) ?? session.calendars[0];
      await openCalendar(session.calendars.some((calendar) => calendar.id === saved) ? saved! : fallback.id);
      if (linkedCalendar === 'shared' && !loadError && calendarId === linkedCalendar) {
        await tick();
        await openEventLink(link);
      }
    } catch (error) {
      if (!handle(error)) {
        phase = 'signed-out';
        loadError = (error as Error).message;
      }
    }
  }

  async function openEventLink(link: URLSearchParams) {
    const action = link.get('action');
    const id = link.get('event');
    if (!id) {
      if (action === 'create') {
        if (writable) openEditor();
        else notify('Editing access is required to create events');
      }
      return;
    }
    let event = events.find((item) => item.id === id);
    if (!event) {
      try { event = await request<CalendarEvent>(`/events/${encodeURIComponent(id)}?calendar=shared`); }
      catch (error) { if (!handle(error)) notify((error as Error).message); return; }
    }
    if (!event) {
      notify('Event not found');
      return;
    }
    select(event.all_day ? event.starts_at : dateKey(new Date(event.starts_at)));
    openEditor(event);
    if (action === 'cancel' && writable && event.status !== 'cancelled') confirmation = 'cancel';
  }

  async function openCalendar(id: string) {
    if (calendarId !== id) events = [];
    calendarId = id;
    localStorage.setItem(SELECTED_KEY, id);
    loadError = '';
    eventsLoading = true;
    const version = ++loadVersion;
    const days = monthDays(month);
    const query = new URLSearchParams({ calendar: id, from: moveDay(days[0], -7), to: moveDay(days[days.length - 1], 8) });
    try {
      const result = await request<{ events: CalendarEvent[] }>('/events?' + query);
      if (calendarId === id && version === loadVersion) events = result.events;
    } catch (error) {
      if (!handle(error) && calendarId === id && version === loadVersion) {
        events = [];
        loadError = (error as Error).message;
      }
    } finally {
      if (version === loadVersion) eventsLoading = false;
    }
  }

  function select(day: string) {
    const date = localDate(day);
    if (date.getMonth() !== month.getMonth() || date.getFullYear() !== month.getFullYear()) {
      month = new Date(date.getFullYear(), date.getMonth(), 1);
      if (calendarId) void openCalendar(calendarId);
    }
    selectedDay = day;
  }

  function navigate(offset: number) {
    const target = new Date(month.getFullYear(), month.getMonth() + offset, 1);
    select(dateKey(target));
  }

  function eventHours(event: CalendarEvent, day: string) {
    if (event.status === 'cancelled') return 'Cancelled';
    if (event.all_day) {
      const last = moveDay(event.ends_at, -1);
      return last === event.starts_at ? 'All day' : `All day · ${shortDay.format(localDate(event.starts_at))} – ${shortDay.format(localDate(last))}`;
    }
    const start = new Date(event.starts_at);
    const end = new Date(event.ends_at);
    if (dateKey(start) === day && dateKey(end) === day) return eventTime.formatRange(start, end);
    if (dateKey(start) === day) return `From ${eventTime.format(start)}`;
    if (dateKey(end) === day) return `Until ${eventTime.format(end)}`;
    return 'Continues all day';
  }

  function dayAt(x: number, y: number) {
    return document.elementFromPoint(x, y)?.closest<HTMLElement>('[data-day]')?.dataset.day;
  }

  function compactDays() {
    return window.matchMedia('(max-width: 36rem), (pointer: coarse)').matches;
  }

  function activateDay(day: string) {
    const again = day === selectedDay;
    select(day);
    if (compactDays() && again && writable) openEditor(undefined, { start: day, end: day, allDay: false });
  }

  function pointerDown(event: PointerEvent) {
    // Touch and compact layouts use the native full-cell button, including keyboard activation.
    if (drag || event.button !== 0 || event.pointerType === 'touch' || compactDays()) return;
    const target = event.target as HTMLElement;
    if (target.closest('.event-chip, .overflow')) return;
    const day = target.closest<HTMLElement>('[data-day]')?.dataset.day;
    if (!day) return;
    drag = { pointerId: event.pointerId, anchor: day, current: day };
    // Keeps the drag from selecting text and follows the pointer outside the grid.
    event.preventDefault();
    grid?.setPointerCapture(event.pointerId);
  }

  function pointerMove(event: PointerEvent) {
    if (!drag || event.pointerId !== drag.pointerId) return;
    const day = dayAt(event.clientX, event.clientY);
    if (day && day !== drag.current) drag.current = day;
  }

  function pointerUp(event: PointerEvent) {
    if (!drag || event.pointerId !== drag.pointerId) return;
    const { anchor, current: end } = drag;
    drag = undefined;
    const [first, last] = anchor <= end ? [anchor, end] : [end, anchor];
    select(first);
    if (!writable) return;
    openEditor(undefined, { start: first, end: last, allDay: first !== last });
  }

  function openEditor(event?: CalendarEvent, preset?: { start: string; end: string; allDay: boolean }) {
    editing = event;
    if (event) {
      form = {
        title: event.title,
        description: event.description,
        location: event.location,
        allDay: event.all_day,
        start: event.all_day ? event.starts_at : localInput(new Date(event.starts_at)),
        end: event.all_day ? moveDay(event.ends_at, -1) : localInput(new Date(event.ends_at)),
      };
    } else {
      const start = preset?.start ?? selectedDay;
      const end = preset?.end ?? start;
      const allDay = preset?.allDay ?? false;
      form = {
        title: '',
        description: '',
        location: '',
        allDay,
        start: allDay ? start : start + 'T09:00',
        end: allDay ? end : end + 'T10:00',
      };
    }
    createRequest = undefined;
    editorError = '';
    confirmation = undefined;
    editor?.showModal();
    if (!event) queueMicrotask(() => document.getElementById('event-title')?.focus());
  }

  function setAllDay(checked: boolean) {
    form.allDay = checked;
    if (checked) {
      form.start = form.start.slice(0, 10);
      form.end = form.end.slice(0, 10);
    } else {
      form.start += 'T09:00';
      form.end += 'T10:00';
    }
  }

  async function saveEvent(event: SubmitEvent) {
    event.preventDefault();
    if (saving || !writable) return;
    saving = true;
    editorError = '';
    const calendar = calendarId;
    try {
      const input: EventInput = {
        title: form.title,
        description: form.description,
        location: form.location,
        all_day: form.allDay,
        status: editing?.status ?? 'scheduled',
        starts_at: form.allDay ? form.start : isoFromInput(form.start, editing?.all_day === false ? editing.starts_at : undefined),
        ends_at: form.allDay ? moveDay(form.end, 1) : isoFromInput(form.end, editing?.all_day === false ? editing.ends_at : undefined),
      };
      const body = JSON.stringify(input);
      let saved: CalendarEvent;
      if (editing) {
        saved = await request('/events/' + editing.id, {
          method: 'PUT',
          body,
          headers: { 'If-Match': `"${editing.revision}"` },
        });
      } else {
        if (createRequest?.body !== body || createRequest.calendar !== calendar) {
          createRequest = { body, key: crypto.randomUUID(), calendar };
        }
        saved = await request('/events?calendar=' + encodeURIComponent(calendar), {
          method: 'POST',
          body,
          headers: { 'Idempotency-Key': createRequest.key },
        });
      }
      if (calendarId === calendar) events = [...events.filter((current) => current.id !== saved.id), saved];
      select(saved.all_day ? saved.starts_at : dateKey(new Date(saved.starts_at)));
      notify(editing ? 'Event updated' : 'Event created');
      editor?.close();
    } catch (error) {
      if (!handle(error)) editorError = (error as Error).message;
    } finally {
      saving = false;
    }
  }

  async function removeEvent(action: 'delete' | 'cancel') {
    if (!editing || saving || !writable) return;
    const { id, revision, title } = editing;
    saving = true;
    editorError = '';
    try {
      const saved = await request<CalendarEvent | undefined>('/events/' + id, {
        method: action === 'delete' ? 'DELETE' : 'PATCH',
        body: action === 'cancel' ? JSON.stringify({ status: 'cancelled' }) : undefined,
        headers: { 'If-Match': `"${revision}"` },
      });
      events = saved ? events.map((event) => event.id === id ? saved : event) : events.filter((event) => event.id !== id);
      notify(`“${title}” ${action === 'delete' ? 'deleted' : 'cancelled'}`);
      editor?.close();
    } catch (error) {
      if (!handle(error)) editorError = (error as Error).message;
    } finally {
      saving = false;
    }
  }

  async function copyEventLink(id: string) {
    const url = new URL('/', location.origin);
    url.searchParams.set('calendar', 'shared');
    url.searchParams.set('event', id);
    try {
      await navigator.clipboard.writeText(url.href);
      notify('Event link copied');
    } catch {
      editorError = 'Could not copy the event link.';
    }
  }

  async function openSubscription() {
    copied = false;
    issuedFeedUrl = '';
    feedError = '';
    feedConfirm = undefined;
    feedCreatedAt = null;
    subscription?.showModal();
    if (calendarId === 'shared') return;
    feedBusy = true;
    try {
      const status = await request<{ created_at: string | null }>(`/calendars/${calendarId}/feed`);
      feedCreatedAt = status.created_at;
    } catch (error) { if (!handle(error)) feedError = (error as Error).message; }
    finally { feedBusy = false; }
  }

  async function changeFeed(action: 'rotate' | 'revoke') {
    if (feedBusy) return;
    feedBusy = true;
    feedError = '';
    copied = false;
    try {
      const path = `/calendars/${calendarId}/feed`;
      if (action === 'revoke') {
        await request<void>(path, { method: 'DELETE' });
        issuedFeedUrl = '';
        feedCreatedAt = null;
      } else {
        const result = await request<{ feed_url: string; created_at: string }>(path, { method: 'POST' });
        issuedFeedUrl = new URL(result.feed_url, location.origin).href;
        feedCreatedAt = result.created_at;
      }
      feedConfirm = undefined;
    } catch (error) { if (!handle(error)) feedError = (error as Error).message; }
    finally { feedBusy = false; }
  }

  async function copyFeed(input: HTMLInputElement) {
    input.select();
    try {
      await navigator.clipboard.writeText(feedUrl);
      copied = true;
    } catch {
      // The selected text can still be copied using the browser.
    }
  }

  function openManager() {
    newCalendarName = '';
    newCalendarShared = false;
    renaming = undefined;
    removing = undefined;
    managerError = '';
    manager?.showModal();
  }

  async function manage<T>(action: () => Promise<T>, done: (result: T) => void | Promise<void>) {
    if (managerBusy) return;
    managerBusy = true;
    managerError = '';
    try {
      await done(await action());
    } catch (error) {
      if (!handle(error)) managerError = (error as Error).message;
    } finally {
      managerBusy = false;
    }
  }

  function tokenPath(id: string) {
    return '/calendars/' + id + '/token';
  }

  function openTokenDialog(calendar: CalendarInfo) {
    void manage(
      () => request<{ created_at: string | null }>(tokenPath(calendar.id)),
      async ({ created_at }) => {
        tokenCalendar = calendar;
        tokenCreatedAt = created_at;
        await tick();
        tokenDialog?.showModal();
      },
    );
  }

  function saveToken() {
    if (!tokenCalendar) return;
    const path = tokenPath(tokenCalendar.id);
    void manage(
      () => request<{ created_at: string; token: string }>(path, { method: 'POST' }),
      ({ created_at, token }) => {
        tokenCreatedAt = created_at;
        apiToken = token;
        tokenAction = undefined;
      },
    );
  }

  function revokeToken() {
    if (!tokenCalendar) return;
    const path = tokenPath(tokenCalendar.id);
    void manage(
      () => request<void>(path, { method: 'DELETE' }),
      () => {
        tokenCreatedAt = null;
        apiToken = '';
        tokenAction = undefined;
        notify('API token revoked');
      },
    );
  }

  function closeTokenDialog() {
    tokenCalendar = undefined;
    tokenCreatedAt = null;
    apiToken = '';
    tokenAction = undefined;
    managerError = '';
  }

  async function copyToken() {
    tokenInput?.select();
    try {
      await navigator.clipboard.writeText(apiToken);
      notify('API token copied');
    } catch {
      // The selected token can also be copied using the browser.
    }
  }

  function createCalendar(event: SubmitEvent) {
    event.preventDefault();
    const name = newCalendarName.trim();
    if (!name) return;
    const personal = !newCalendarShared;
    void manage(
      () => request<CalendarInfo>('/calendars', { method: 'POST', body: JSON.stringify({ name, personal }) }),
      async (created) => {
        session!.calendars = [...session!.calendars, created].sort((a, b) => Number(a.personal) - Number(b.personal));
        newCalendarName = '';
        newCalendarShared = false;
        await openCalendar(created.id);
        notify(`Calendar “${created.name}” created`);
      },
    );
  }

  function renameCalendar(event: SubmitEvent) {
    event.preventDefault();
    if (!renaming) return;
    const { id, name } = renaming;
    void manage(
      () => request<CalendarInfo>('/calendars/' + id, { method: 'PATCH', body: JSON.stringify({ name }) }),
      (updated) => {
        session!.calendars = session!.calendars.map((calendar) => calendar.id === id ? updated : calendar);
        renaming = undefined;
        notify('Calendar renamed');
      },
    );
  }

  function deleteCalendar(id: string) {
    const name = session?.calendars.find((calendar) => calendar.id === id)?.name ?? 'Calendar';
    void manage(
      () => request<void>('/calendars/' + id, { method: 'DELETE' }),
      async () => {
        session!.calendars = session!.calendars.filter((calendar) => calendar.id !== id);
        removing = undefined;
        if (calendarId === id) await openCalendar(session!.calendars[0].id);
        notify(`Calendar “${name}” deleted`);
      },
    );
  }
</script>

{#if phase !== 'ready' || !session}
  <main class="sign-in">
    <div class="login-card">
      <div class="calendar-mark" aria-hidden="true"><span></span></div>
      <h1>Calendar</h1>
      {#if phase === 'loading'}
        <p class="muted">Loading…</p>
      {:else if phase === 'unavailable'}
        <p class="error" role="alert">Sign-in is not configured for this calendar. Ask the administrator to set up authentik.</p>
      {:else}
        <p class="muted">Sign in with your authentik account to manage events.</p>
        {#if loadError}<p class="error" role="alert">{loadError}</p>{/if}
        <a class="btn primary block" href="/auth/login">Sign in with authentik</a>
      {/if}
    </div>
  </main>
{:else}
  <header class="site-header">
    <div class="header-inner">
      <div class="brand">
        <div class="calendar-mark" aria-hidden="true"><span></span></div>
        <label class="visually-hidden" for="calendar-switcher">Calendar</label>
        <select id="calendar-switcher" class="switcher" value={calendarId} onchange={(event) => void openCalendar(event.currentTarget.value)}>
          <optgroup label="Shared">
            {#each session.calendars.filter((calendar) => !calendar.personal) as calendar (calendar.id)}
              <option value={calendar.id}>{calendar.name}</option>
            {/each}
          </optgroup>
          {#if session.calendars.some((calendar) => calendar.personal)}
            <optgroup label="My calendars">
              {#each session.calendars.filter((calendar) => calendar.personal) as calendar (calendar.id)}
                <option value={calendar.id}>{calendar.name}</option>
              {/each}
            </optgroup>
          {/if}
        </select>
        {#if !writable}<span class="badge">View only</span>{/if}
      </div>
      <div class="header-actions">
        <button class="small" onclick={openManager}>Calendars</button>
        <button class="small" onclick={openSubscription}>Subscribe</button>
        <span class="small muted user">{session.user.name}</span>
        <button class="small ghost" onclick={nextTheme} title="Theme: {theme.choice} (click to change)" aria-label="Change theme, currently {theme.choice}">{theme.choice === 'dark' ? '🌙' : theme.choice === 'light' ? '☀️' : '🖥️'}</button>
        <form method="post" action="/auth/logout"><button class="small" type="submit">Sign out</button></form>
      </div>
    </div>
  </header>

  <main class="workspace">
    <div class="toolbar">
      <h2>{monthLabel.format(month)}</h2>
      <div class="controls">
        <button class="today-button" onclick={() => select(dateKey(new Date()))}>Today</button>
        <div class="month-nav">
          <button aria-label="Previous month" onclick={() => navigate(-1)}><span class="chevron previous" aria-hidden="true"></span></button>
          <button aria-label="Next month" onclick={() => navigate(1)}><span class="chevron next" aria-hidden="true"></span></button>
        </div>
        {#if writable}<button class="primary" onclick={() => openEditor()}>New event</button>{/if}
      </div>
    </div>
    {#if eventsLoading}
      <p class="load-status" role="status">Loading events…</p>
    {:else if loadError}
      <div class="load-error">
        <p role="alert"><strong>Events unavailable.</strong> {loadError}</p>
        <button onclick={() => void openCalendar(calendarId)}>Retry</button>
      </div>
    {/if}

    <div class="workspace-grid" aria-busy={eventsLoading}>
      <section class="month-panel" aria-label={monthLabel.format(month)}>
        <div class="weekdays" aria-hidden="true">
          {#each weekdays as day (day)}<span>{day}</span>{/each}
        </div>
        <div
          class="month-grid"
          class:dragging={range}
          class:creatable={writable}
          bind:this={grid}
        >
          {#each visibleDays as day (day.key)}
            <div
              class="day"
              data-day={day.key}
              class:outside={!day.inMonth}
              class:selected={day.key === selectedDay}
              class:in-range={range && day.key >= range[0] && day.key <= range[1]}
            >
              <button
                class="day-number"
                class:current={day.key === today}
                aria-pressed={day.key === selectedDay}
                aria-current={day.key === today ? 'date' : undefined}
                aria-label={`${dayLabel.format(localDate(day.key))}, ${eventsLoading ? 'loading events' : loadError ? 'events unavailable' : `${day.events.length} ${day.events.length === 1 ? 'event' : 'events'}`}`}
                onclick={() => activateDay(day.key)}
              >
                <span class="day-number-value">{Number(day.key.slice(-2))}</span>
                <span class="day-indicators" aria-hidden="true">
                  {#each day.events.slice(0, 3) as event (event.id)}<span class="day-indicator" class:cancelled={event.status === 'cancelled'}></span>{/each}
                  {#if day.events.length > 3}<span class="day-more">+</span>{/if}
                </span>
              </button>
              {#if eventsLoading && day.events.length === 0}<span class="day-loading" aria-hidden="true"></span>{/if}
              {#each day.events.slice(0, 2) as event (event.id)}
                <button
                  class="event-chip"
                  class:all-day={event.all_day}
                  class:cancelled={event.status === 'cancelled'}
                  title={event.title}
                  onclick={() => { select(day.key); openEditor(event); }}
                >
                  <span class="event-dot" aria-hidden="true"></span>{event.title}
                </button>
              {/each}
              {#if day.events.length > 2}
                <button class="overflow" onclick={() => select(day.key)}>+{day.events.length - 2} more</button>
              {/if}
            </div>
          {/each}
        </div>
      </section>

      <aside class="agenda" aria-label="Daily agenda">
        <header>
          <div>
            <h3>{dayLabel.format(localDate(selectedDay))}</h3>
            <p>{timeZone.replaceAll('_', ' ')}</p>
          </div>
          {#if writable}
            <button class="small" aria-label="Add an event on this day" onclick={() => openEditor()}>Add</button>
          {/if}
        </header>
        {#if eventsLoading}
          <p class="empty">Loading this day’s events…</p>
        {:else if loadError}
          <p class="empty">This day’s events are unavailable. Use Retry to load the calendar again.</p>
        {:else if agenda.length === 0}
          <p class="empty">No events scheduled.</p>
        {:else}
          <ul>
            {#each agenda as event (event.id)}
              <li>
                <button class="agenda-event" class:cancelled={event.status === 'cancelled'} onclick={() => openEditor(event)}>
                  <span class="agenda-time">{eventHours(event, selectedDay)}</span>
                  <strong>{event.title}</strong>
                  {#if event.location}<span class="agenda-location">{event.location}</span>{/if}
                </button>
              </li>
            {/each}
          </ul>
        {/if}
        {#if writable}
          <p class="hint"><span class="desktop-hint">Click a day to add an event, or drag across days for a multi-day event.</span><span class="touch-hint">Tap a day to see its agenda. Tap it again or choose Add to create an event.</span></p>
        {/if}
      </aside>
    </div>
  </main>

  <dialog bind:this={editor} aria-labelledby="editor-title" oncancel={(event) => { if (saving) event.preventDefault(); }}>
    <h2 id="editor-title">{!writable ? 'Event' : editing ? 'Edit event' : 'New event'}</h2>
    <p class="dialog-calendar">{current?.name}</p>
    <form onsubmit={saveEvent}>
      <fieldset disabled={!writable}>
        <label for="event-title">Title</label>
        <input id="event-title" bind:value={form.title} maxlength="160" required />
        <label class="checkbox"><input type="checkbox" checked={form.allDay} onchange={(event) => setAllDay(event.currentTarget.checked)} /> All day</label>
        <div class="date-fields">
          <div>
            <label for="event-start">Starts</label>
            {#if form.allDay}
              <input id="event-start" type="date" bind:value={form.start} required />
            {:else}
              <input id="event-start" type="datetime-local" bind:value={form.start} required />
            {/if}
          </div>
          <div>
            <label for="event-end">Ends</label>
            {#if form.allDay}
              <input id="event-end" type="date" bind:value={form.end} min={form.start} required />
            {:else}
              <input id="event-end" type="datetime-local" bind:value={form.end} required />
            {/if}
          </div>
        </div>
        <label for="event-location">Location</label>
        <input id="event-location" bind:value={form.location} maxlength="250" />
        <label for="event-description">Description</label>
        <textarea id="event-description" bind:value={form.description} maxlength="4000" rows="3"></textarea>
      </fieldset>
      {#if editorError}<p class="error" role="alert">{editorError}</p>{/if}
      {#if editing && calendarId === 'shared' && !confirmation}
        <button type="button" class="small" onclick={() => editing && void copyEventLink(editing.id)}>Copy event link</button>
      {/if}
      {#if !writable}
        <div class="dialog-actions">
          <button type="button" onclick={() => editor?.close()}>Close</button>
        </div>
      {:else if confirmation}
        <p class="delete-prompt">{confirmation === 'delete' ? 'Delete this event from the calendar?' : 'Mark this event as cancelled?'}</p>
        <div class="dialog-actions">
          <button type="button" disabled={saving} onclick={() => { confirmation = undefined; }}>Keep event</button>
          <button type="button" class="danger" disabled={saving} onclick={() => confirmation && void removeEvent(confirmation)}>{confirmation === 'delete' ? 'Delete event' : 'Cancel event'}</button>
        </div>
      {:else}
        <div class="dialog-actions">
          {#if editing}<button type="button" class="ghost delete" disabled={saving} onclick={() => { confirmation = 'delete'; }}>Delete</button>{/if}
          {#if editing?.status === 'scheduled'}
            <button type="button" class="ghost" disabled={saving} onclick={() => { confirmation = 'cancel'; }}>Cancel event</button>
          {/if}
          <button type="button" disabled={saving} onclick={() => editor?.close()}>Close</button>
          <button type="submit" class="primary" disabled={saving}>{saving ? 'Saving…' : editing ? 'Save changes' : 'Create event'}</button>
        </div>
      {/if}
    </form>
  </dialog>

  <dialog bind:this={subscription} aria-labelledby="subscribe-title">
    <h2 id="subscribe-title">Subscribe to {current?.name}</h2>
    <p>Add this read-only link in Google Calendar or Apple Calendar. Anyone with the link can view the feed.</p>
    {#if feedUrl}
      <label for="feed-url">Subscription URL</label>
      <input id="feed-url" type="url" readonly value={feedUrl} bind:this={feedInput} />
      {#if calendarId !== 'shared'}<p>Save this link now. The secret is shown only once.</p>{/if}
    {:else if feedCreatedAt}
      <p>A feed link is active. Its secret cannot be retrieved. Use your saved link or ask a calendar editor for it.</p>
    {:else if !writable}
      <p>Ask a calendar editor to generate and share a subscription link.</p>
    {/if}
    {#if feedError}<p class="error" role="alert">{feedError}</p>{/if}
    {#if feedConfirm}
      <p>{feedConfirm === 'rotate' ? 'Replace the subscription link?' : 'Revoke the subscription link?'} Existing subscriptions will lose access immediately.</p>
      <div class="dialog-actions">
        <button disabled={feedBusy} onclick={() => { feedConfirm = undefined; }}>Keep link</button>
        <button class="danger" disabled={feedBusy} onclick={() => changeFeed(feedConfirm!)}>{feedConfirm === 'rotate' ? 'Replace link' : 'Revoke link'}</button>
      </div>
    {/if}
    <div class="dialog-actions">
      <button disabled={feedBusy} onclick={() => subscription?.close()}>Done</button>
      {#if calendarId !== 'shared' && writable && !feedConfirm}
        {#if feedCreatedAt}
          <button disabled={feedBusy} onclick={() => { feedConfirm = 'revoke'; }}>Revoke link</button>
          <button disabled={feedBusy} onclick={() => { feedConfirm = 'rotate'; }}>Rotate link</button>
        {:else}
          <button disabled={feedBusy} onclick={() => changeFeed('rotate')}>Generate link</button>
        {/if}
      {/if}
      {#if feedUrl}<button class="primary" onclick={() => { if (feedInput) void copyFeed(feedInput); }}>{copied ? 'Copied' : 'Copy link'}</button>{/if}
    </div>
  </dialog>

  <dialog bind:this={manager} aria-labelledby="manager-title" class="manager">
    <h2 id="manager-title">Calendars</h2>
    <p>Shared calendars are visible to everyone who signs in. Personal calendars are visible only to you.</p>
    <ul class="calendar-list">
      {#each session.calendars as calendar (calendar.id)}
        <li>
          {#if renaming?.id === calendar.id}
            <form class="rename" onsubmit={renameCalendar}>
              <label class="visually-hidden" for="rename-{calendar.id}">Calendar name</label>
              <input id="rename-{calendar.id}" bind:value={renaming.name} maxlength="80" required />
              <button type="submit" class="small primary" disabled={managerBusy}>Save</button>
              <button type="button" class="small" disabled={managerBusy} onclick={() => { renaming = undefined; }}>Cancel</button>
            </form>
          {:else if removing === calendar.id}
            <span class="calendar-name">Delete “{calendar.name}” and all its events?</span>
            <button class="small" disabled={managerBusy} onclick={() => { removing = undefined; }}>Keep</button>
            <button class="small danger" disabled={managerBusy} onclick={() => deleteCalendar(calendar.id)}>Delete</button>
          {:else}
            <button class="calendar-name link" onclick={() => { void openCalendar(calendar.id); manager?.close(); }}>
              {calendar.name}
              {#if calendar.id === calendarId}<span class="badge accent">Open</span>{/if}
            </button>
            {#if !calendar.personal}
              <span class="badge">{calendar.writable ? 'Shared' : 'Shared · view only'}</span>
            {/if}
            {#if calendar.writable}
              <button class="small ghost" disabled={managerBusy} onclick={() => openTokenDialog(calendar)}>API token</button>
            {/if}
            {#if calendar.id !== 'shared' && calendar.writable}
              <button class="small ghost" disabled={managerBusy} onclick={() => { renaming = { id: calendar.id, name: calendar.name }; removing = undefined; }}>Rename</button>
              <button class="small ghost delete" disabled={managerBusy} onclick={() => { removing = calendar.id; renaming = undefined; }}>Delete</button>
            {/if}
          {/if}
        </li>
      {/each}
    </ul>
    <form class="new-calendar" onsubmit={createCalendar}>
      <label for="new-calendar">New calendar</label>
      <div class="row">
        <input id="new-calendar" bind:value={newCalendarName} maxlength="80" placeholder="e.g. Work" required />
        <button type="submit" class="primary" disabled={managerBusy}>Create</button>
      </div>
      {#if session.user.shared_editor}
        <label class="checkbox"><input type="checkbox" bind:checked={newCalendarShared} /> Shared with everyone who can sign in</label>
      {/if}
    </form>
    {#if managerError}<p class="error" role="alert">{managerError}</p>{/if}
    <div class="dialog-actions">
      <button onclick={() => manager?.close()}>Done</button>
    </div>
  </dialog>

  <dialog bind:this={tokenDialog} aria-labelledby="token-title" onclose={closeTokenDialog}
    oncancel={(event) => { if (managerBusy) event.preventDefault(); }}>
    <h2 id="token-title">{tokenCalendar?.name} API token</h2>
    <p>Use this token to read and change events on this calendar.</p>
    <label for="api-calendar-id">Calendar ID</label>
    <input id="api-calendar-id" readonly value={tokenCalendar?.id ?? ''} onfocus={(event) => event.currentTarget.select()} />
    {#if apiToken}
      <label for="calendar-api-token">API token</label>
      <div class="row">
        <input id="calendar-api-token" readonly autocomplete="off" value={apiToken} bind:this={tokenInput} />
        <button onclick={() => void copyToken()}>Copy token</button>
      </div>
      <p>Save the token now. It is shown only once.</p>
    {:else if tokenCreatedAt}
      <p>An API token is active for this calendar.</p>
    {/if}
    {#if managerError}<p class="error" role="alert">{managerError}</p>{/if}
    {#if tokenAction}
      <p>{tokenAction === 'rotate' ? 'Replace the active token?' : 'Revoke the active token?'} Integrations using it will lose access immediately.</p>
      <div class="dialog-actions">
        <button disabled={managerBusy} onclick={() => { tokenAction = undefined; }}>Cancel</button>
        <button class="danger" disabled={managerBusy} onclick={tokenAction === 'rotate' ? saveToken : revokeToken}>
          {tokenAction === 'rotate' ? 'Replace token' : 'Revoke token'}
        </button>
      </div>
    {:else}
      <div class="dialog-actions">
        <button disabled={managerBusy} onclick={() => tokenDialog?.close()}>Done</button>
        {#if tokenCreatedAt}
          <button disabled={managerBusy} onclick={() => { tokenAction = 'revoke'; }}>Revoke</button>
          <button disabled={managerBusy} onclick={() => { tokenAction = 'rotate'; }}>Rotate</button>
        {:else}
          <button class="primary" disabled={managerBusy} onclick={saveToken}>Generate token</button>
        {/if}
      </div>
    {/if}
  </dialog>
{/if}

{#if toast}
  {#key toast.id}
    <Snackbar message={toast.message} onclose={() => { toast = undefined; }} />
  {/key}
{/if}

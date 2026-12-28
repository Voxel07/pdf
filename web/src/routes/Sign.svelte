<script lang="ts">
  import { onDestroy, tick } from 'svelte';
  import { request, ApiError, CHECKED, downloadBlob, type Field, type Section, fmtDate, fmtDateTime } from '../lib/api';
  import DateInput from '../lib/DateInput.svelte';
  import { dotDate, textToIso, isoToText } from '../lib/datetime';
  import { openPdf, openPdfBlob, type PdfDoc } from '../lib/pdf';
  import PdfPreview from '../lib/PdfPreview.svelte';
  import PdfViewer from '../lib/PdfViewer.svelte';
  import SignaturePad from '../lib/SignaturePad.svelte';
  import { navigate } from '../lib/router.svelte';
  import { signerPrefill } from '../lib/signer-prefill';
  import { errorText, toast, toastError } from '../lib/toast.svelte';

  let { token }: { token: string } = $props();

  interface FormData {
    template: { name: string; description: string; page_count: number; pdf_sha256: string; fields: Field[]; sections: Section[] };
    person_name: string;
    status: string;
    can_edit: boolean;
    /** a full continuous document, whose signer can start the next one */
    can_continue: boolean;
    completed_at: string | null;
    valid_until: string | null;
    values: Record<string, { value: string; display?: string | null; image?: string | null; round_id: number }>;
    sections: Record<string, { done: boolean; at: string | null }>;
  }

  const base = $derived(`/api/public/s/${token}`);
  const sessionKey = $derived(`pdfsign_session_${token}`);

  let phase = $state<'loading' | 'gate' | 'form' | 'error'>('loading');
  let error = $state('');
  let templateName = $state('');
  let nameInput = $state('');
  let unlocking = $state(false);
  let session = $state(sessionStorage.getItem(`pdfsign_session_${location.pathname.split('/')[2]}`) ?? '');
  let form = $state<FormData | null>(null);
  let doc = $state<PdfDoc | null>(null);
  let docError = $state('');
  let pdfTask: Awaited<ReturnType<typeof openPdf>> | null = null;
  /** Where entries are typed: in a list of text boxes, or directly on the PDF. */
  let mode = $state<'form' | 'pdf'>('form');
  /** The filled PDF shown for checking before it is submitted. */
  let review = $state<PdfDoc | null>(null);
  let reviewTask: Awaited<ReturnType<typeof openPdfBlob>> | null = null;
  let preparing = $state(false);
  const pdfAbort = new AbortController();
  let closed = false;
  onDestroy(() => {
    closed = true;
    pdfAbort.abort();
    if (originalUrl) URL.revokeObjectURL(originalUrl);
    void pdfTask?.destroy().catch(() => {});
    void reviewTask?.destroy().catch(() => {});
  });
  let input = $state<Record<string, string>>({});
  let active = $state<Record<number, boolean>>({});
  let showOptional = $state(3);
  let padFor = $state<Field | null>(null);
  let submitting = $state(false);
  let submitError = $state('');
  let justSubmitted = $state(false);

  function localToday() {
    const now = new Date();
    return `${now.getFullYear()}-${String(now.getMonth() + 1).padStart(2, '0')}-${String(now.getDate()).padStart(2, '0')}`;
  }
  let formPanel = $state<HTMLElement>();
  let confirmation = $state<HTMLDivElement>();
  let submitCard = $state<HTMLDivElement>();
  let originalUrl = $state('');
  let openingOriginal = $state(false);
  // set when the document was opened through a general (QR) link
  const returnTo = sessionStorage.getItem(`pdfsign_return_${location.pathname.split('/')[2]}`);

  function nextPerson() {
    sessionStorage.removeItem(sessionKey);
    sessionStorage.removeItem(`pdfsign_zip_${token}`);
    sessionStorage.removeItem(`pdfsign_return_${token}`);
    navigate(returnTo ?? '/');
  }

  async function init() {
    try {
      const info = await request('GET', base);
      templateName = info.template_name;
      if (info.revoked) throw new ApiError(410, 'revoked', 'This link has been revoked.');
      if (info.locked) throw new ApiError(423, 'locked', 'This link is locked after too many wrong attempts. Please ask for a new link.');
      if (session) {
        try {
          await loadForm(await request('GET', `${base}/form`, undefined, { 'x-session': session }));
          return;
        } catch (e) {
          if (!(e instanceof ApiError && e.status === 401)) throw e;
          sessionStorage.removeItem(sessionKey);
          session = '';
        }
      }
      phase = 'gate';
    } catch (e) {
      error = e instanceof Error ? e.message : String(e);
      phase = 'error';
    }
  }

  async function unlock(ev: SubmitEvent) {
    ev.preventDefault();
    unlocking = true;
    error = '';
    try {
      const r = await request('POST', `${base}/unlock`, { name: nameInput });
      session = r.session;
      sessionStorage.setItem(sessionKey, session);
      await loadForm(r.form);
    } catch (e) {
      error = errorText(e);
      toastError(e);
      if (e instanceof ApiError && e.status === 423) phase = 'error';
    } finally {
      unlocking = false;
    }
  }

  function editableSections(f: FormData) {
    if (!f.can_edit) return [];
    return f.template.sections.filter((s) => !f.sections[s.id]?.done
      && f.template.fields.some((field) => field.section === s.id && !field.autofill));
  }

  async function loadForm(f: FormData) {
    if (closed) return;
    form = f;
    const open = editableSections(f);
    const act: Record<number, boolean> = {};
    for (const s of open) {
      if (s.required || active[s.id]) act[s.id] = true;
    }
    // if all required sections are done, pre-select the first open optional one
    if (Object.keys(act).length === 0 && open[0]) act[open[0].id] = true;
    active = act;
    const editable = f.template.fields.filter((field) => !f.values[field.id] && open.some((s) => s.id === field.section));
    // entries survive an expired session
    const kept = Object.fromEntries(editable.filter((field) => input[field.id] !== undefined).map((field) => [field.id, input[field.id]]));
    input = { ...signerPrefill(editable, f.person_name, sessionStorage.getItem(`pdfsign_zip_${token}`) ?? ''), ...kept };
    phase = 'form';
    if (mode === 'pdf' || !open.length) void showDocument();
  }

  /** Loads the PDF the first time it is shown. */
  async function showDocument() {
    if (doc || pdfTask) return;
    docError = '';
    try {
      const task = await openPdf(`${base}/template.pdf`, { 'x-session': session }, pdfAbort.signal);
      if (closed) { await task.destroy(); return; }
      pdfTask = task;
      const loaded = await task.promise;
      if (!closed) doc = loaded;
    } catch (e) {
      pdfTask = null;
      if (!closed) docError = errorText(e);
    }
  }

  function setMode(next: 'form' | 'pdf') {
    mode = next;
    submitError = '';
    if (next === 'pdf') void showDocument();
  }

  const sections = $derived(form?.template.sections ?? []);
  /** The only section, still with its default name: a heading would tell the signer nothing. */
  const unnamed = $derived(sections.length === 1 && sections[0].name === 'Main');
  const doneSections = $derived(sections.filter((s) => form?.sections[s.id]?.done));
  const openSections = $derived(form ? editableSections(form) : []);
  const openRequired = $derived(openSections.filter((s) => s.required));
  const openOptional = $derived(openSections.filter((s) => !s.required));
  const visibleOptional = $derived(openOptional.slice(0, Math.max(showOptional, openOptional.findLastIndex((s) => active[s.id]) + 1)));
  const fieldsOf = (sid: number) => (form?.template.fields ?? []).filter((f) => f.section === sid);
  const canFill = (f: Field) => !!form?.can_edit && !form.sections[f.section]?.done && !f.autofill;
  const isEditable = (f: Field) => canFill(f) && !!active[f.section];

  function autofillPreview(f: Field) {
    if (f.autofill === 'person_name') return form?.person_name ?? '';
    if (f.autofill === 'today') return displayDate(localToday(), f.format);
    if (f.autofill === 'discord_id') return 'Discord ID';
    return '';
  }

  function displayDate(iso: string, fmt?: string) {
    const [y, m, d] = iso.split('-');
    if (!y || !m || !d) return iso;
    return (fmt ?? 'DD.MM.YYYY').replace('YYYY', y).replace('MM', m).replace('DD', d);
  }

  function focusField(f: Field) {
    if (!canFill(f)) return;
    active[f.section] = true;
    if (f.type === 'signature') {
      padFor = f;
      return;
    }
    setTimeout(() => {
      const el = document.getElementById(`in-${f.id}`);
      el?.scrollIntoView({ behavior: 'smooth', block: 'center' });
      el?.focus();
    }, 30);
  }

  function missingRequired(): Field[] {
    const out: Field[] = [];
    for (const s of sections) {
      if (!active[s.id] || form?.sections[s.id]?.done) continue;
      for (const f of fieldsOf(s.id)) if (f.required && !f.autofill && !input[f.id]?.trim()) out.push(f);
    }
    return out;
  }

  const requiredFields = $derived((form?.template.fields ?? []).filter((f) => isEditable(f) && f.required));
  const requiredComplete = $derived(requiredFields.filter((f) => !!input[f.id]?.trim()).length);

  const jumpLabel = $derived(!requiredFields.length ? 'Go to the form'
    : requiredComplete === requiredFields.length ? (mode === 'form' ? 'Review document' : 'Sign & submit')
    : requiredComplete ? 'Next required field' : 'Fill in & sign');

  // the bottom bar would only repeat the submit button once that is on screen
  let submitVisible = $state(false);
  $effect(() => {
    if (!submitCard) return;
    const seen = new IntersectionObserver(([entry]) => (submitVisible = entry.isIntersecting));
    seen.observe(submitCard);
    return () => { seen.disconnect(); submitVisible = false; };
  });

  function jumpToForm() {
    const missing = missingRequired()[0];
    if (missing) focusField(missing);
    else if (!requiredFields.length && mode === 'form') formPanel?.querySelector('.sec-card')?.scrollIntoView({ behavior: 'smooth', block: 'start' });
    else {
      const target = activeCount ? submitCard : formPanel;
      target?.scrollIntoView({ behavior: 'smooth', block: 'start' });
      (target?.querySelector('button, input, select') as HTMLElement | null)?.focus({ preventScroll: true });
    }
  }

  const activeCount = $derived(openSections.filter((s) => active[s.id]).length);

  function reject(message: string, field?: Field) {
    submitError = message;
    toast(message, 'error');
    if (field) focusField(field);
    return null;
  }

  /** The entries of the chosen sections, or null when something is missing. */
  function collect(): Record<string, string> | null {
    submitError = '';
    const missing = missingRequired();
    if (missing.length) {
      return reject(`Please fill in: ${missing.map((f) => f.name).join(', ')}`, missing[0]);
    }
    const badDate = form!.template.fields.find((f) => f.type === 'date' && isEditable(f) && input[f.id]?.trim() && !textToIso(isoToText(input[f.id])));
    if (badDate) {
      return reject(`Please enter a valid date as dd.mm.yyyy: ${badDate.name}`, badDate);
    }
    const values: Record<string, string> = {};
    for (const [k, v] of Object.entries(input)) {
      const f = form!.template.fields.find((x) => x.id === k);
      if (f && active[f.section] && v?.trim()) values[k] = v;
    }
    if (Object.keys(values).length === 0) {
      return reject('Please fill in at least one field.');
    }
    return values;
  }

  function closeReview() {
    review = null;
    void reviewTask?.destroy().catch(() => {});
    reviewTask = null;
  }

  /** The fields or the PDF changed while this was open: shows the new version, with the entries kept. */
  async function reloadChanged() {
    closeReview();
    void pdfTask?.destroy().catch(() => {});
    pdfTask = null;
    doc = null;
    if (originalUrl) URL.revokeObjectURL(originalUrl);
    originalUrl = '';
    try {
      await loadForm(await request('GET', `${base}/form`, undefined, { 'x-session': session }));
      submitError = 'This document was changed in the meantime. Please check it again; your entries are kept.';
      toast(submitError, 'error');
    } catch (e) {
      sendFailed(e);
    }
  }

  function sendFailed(e: unknown) {
    if (e instanceof ApiError && e.code === 'template_changed') {
      void reloadChanged();
      return;
    }
    if (e instanceof ApiError && e.status === 401) {
      sessionStorage.removeItem(sessionKey);
      session = '';
      closeReview();
      phase = 'gate';
      error = 'Your session expired. Please enter your name again; your entries are kept.';
      toast(error, 'error');
    } else {
      submitError = errorText(e);
      toastError(e);
    }
  }

  /** Has the server write the entries into the PDF, so that what is accepted is what gets signed. */
  async function openReview() {
    const values = form?.can_edit && !preparing ? collect() : null;
    if (!values) return;
    preparing = true;
    try {
      const blob = await request<Blob>('POST', `${base}/preview.pdf`, { values, pdf_sha256: form!.template.pdf_sha256 }, { 'x-session': session });
      const task = await openPdfBlob(blob);
      if (closed) { await task.destroy(); return; }
      reviewTask = task;
      const loaded = await task.promise;
      if (closed) return;
      review = loaded;
      await tick();
      window.scrollTo(0, 0);
      document.getElementById('review-title')?.focus({ preventScroll: true });
    } catch (e) {
      sendFailed(e);
    } finally {
      preparing = false;
    }
  }

  async function backToEditing() {
    closeReview();
    submitError = '';
    await tick();
    window.scrollTo(0, 0);
  }

  async function submit() {
    const values = form?.can_edit && !submitting ? collect() : null;
    if (!values) return;
    submitting = true;
    try {
      const f = await request('POST', `${base}/submit`, { values, pdf_sha256: form!.template.pdf_sha256 }, { 'x-session': session });
      closeReview();
      await loadForm(f);
      justSubmitted = true;
      toast('Document signed and saved');
      await tick();
      confirmation?.focus({ preventScroll: true });
      confirmation?.scrollIntoView({ behavior: 'smooth', block: 'center' });
    } catch (e) {
      sendFailed(e);
    } finally {
      submitting = false;
    }
  }

  let continuing = $state(false);
  /** A full continuous document goes on in a new one, opened with its own temporary address. */
  async function continueDocument() {
    continuing = true;
    try {
      const r = await request('POST', `${base}/continue`, {}, { 'x-session': session });
      sessionStorage.setItem(`pdfsign_session_${r.handle}`, r.session);
      for (const key of ['zip', 'return']) {
        const value = sessionStorage.getItem(`pdfsign_${key}_${token}`);
        if (value) sessionStorage.setItem(`pdfsign_${key}_${r.handle}`, value);
      }
      toast('Opened a new document');
      navigate(`/s/${r.handle}`);
    } catch (e) {
      sendFailed(e);
    } finally {
      continuing = false;
    }
  }

  function boxStyle(f: Field) {
    return `left:${f.x * 100}%;top:${f.y * 100}%;width:${f.w * 100}%;height:${f.h * 100}%`;
  }

  /** Text size as pdf.rs draws it, relative to the page width. */
  function fontSize(f: Field, page: { widthPt: number; heightPt: number }) {
    const points = f.font_size ?? Math.min(12, Math.max(6, f.h * page.heightPt * 0.68));
    return (points / page.widthPt) * 100;
  }

  init();

  /** The session goes in a header, never in a URL (history, logs, referrers). */
  async function fetchSigned(): Promise<{ blob: Blob; filename: string }> {
    const res = await fetch(`${base}/signed.pdf`, { headers: { 'x-session': session } });
    if (!res.ok) throw new Error(res.status === 401 ? 'Your session expired. Please enter your name again.' : `Download failed (${res.status})`);
    const m = /filename="([^"]+)"/.exec(res.headers.get('content-disposition') ?? '');
    return { blob: await res.blob(), filename: m?.[1] ?? 'signed.pdf' };
  }

  async function downloadSigned() {
    error = '';
    try {
      const f = await fetchSigned();
      await downloadBlob(f.blob, f.filename);
    } catch (e) {
      error = errorText(e);
      toastError(e);
    }
  }

  async function prepareOriginal() {
    const tab = window.open('', '_blank');
    if (tab) tab.opener = null;
    openingOriginal = true;
    error = '';
    try {
      const res = await fetch(`${base}/template.pdf`, { headers: { 'x-session': session } });
      if (!res.ok) throw new Error(res.status === 401 ? 'Your session expired. Please enter your name again.' : `Could not open PDF (${res.status})`);
      originalUrl = URL.createObjectURL(await res.blob());
      await tick();
      document.getElementById('original-pdf')?.focus();
      if (tab) tab.location.href = originalUrl;
    } catch (e) {
      tab?.close();
      error = errorText(e);
      toastError(e);
    } finally { openingOriginal = false; }
  }

  let previewing = $state(false);
</script>

{#snippet consent()}
  <p class="small muted">By submitting, you confirm the entries above and agree that your hand-drawn signature is legally binding. Submitted sections cannot be changed afterwards.</p>
{/snippet}

{#snippet check()}
  <svg class="check" viewBox="0 0 100 100" role="img" aria-label="checked"><path d="M16 52 40 78 84 22" /></svg>
{/snippet}

<!-- an input drawn right on the PDF, in the size its text gets there -->
{#snippet cell(f: Field)}
  {#if f.type === 'signature'}
    <button type="button" class="cell" id="in-{f.id}" aria-label="{f.name}: sign" onclick={() => (padFor = f)}>
      {#if input[f.id]}<img src={input[f.id]} alt="signature" />{:else}<span class="ph">✍ Sign</span>{/if}
    </button>
  {:else if f.type === 'checkbox'}
    <button type="button" class="cell" id="in-{f.id}" role="checkbox" aria-checked={input[f.id] === CHECKED} aria-label={f.name} onclick={() => (input[f.id] = input[f.id] === CHECKED ? '' : CHECKED)}>
      {#if input[f.id] === CHECKED}{@render check()}{/if}
    </button>
  {:else if f.type === 'select'}
    <select class="cell" id="in-{f.id}" aria-label={f.name} bind:value={input[f.id]}>
      <option value="">{f.name}</option>
      {#each f.options ?? [] as o}<option value={o}>{o}</option>{/each}
    </select>
  {:else if f.type === 'date'}
    <input class="cell" id="in-{f.id}" type="text" inputmode="numeric" autocomplete="off" aria-label="{f.name} (dd.mm.yyyy)" placeholder="dd.mm.yyyy" value={isoToText(input[f.id] ?? '')} oninput={dotDate} onchange={(e) => (input[f.id] = textToIso(e.currentTarget.value) ?? e.currentTarget.value.trim())} />
  {:else if f.type === 'number'}
    <input class="cell" id="in-{f.id}" type="number" step="any" min={f.min} max={f.max} aria-label={f.name} placeholder={f.placeholder ?? f.name} value={input[f.id] ?? ''} oninput={(e) => (input[f.id] = e.currentTarget.value)} />
  {:else}
    <input class="cell" id="in-{f.id}" type="text" aria-label={f.name} placeholder={f.placeholder ?? f.name} bind:value={input[f.id]} />
  {/if}
{/snippet}

<div class="sign-page">
  <header>
    <div class="brand">✍️ {templateName || 'Document'}</div>
    {#if phase === 'form'}
      {#if originalUrl}<a id="original-pdf" class="btn small" href={originalUrl} target="_blank" rel="noopener" data-external>Open original PDF</a>
      {:else}<button class="small" onclick={prepareOriginal} disabled={openingOriginal}>{openingOriginal ? 'Opening PDF…' : 'Open original PDF'}</button>{/if}
    {/if}
  </header>

  {#if phase === 'loading'}
    <div class="center muted">Loading…</div>
  {:else if phase === 'error'}
    <div class="center"><div class="card narrow"><h2>Cannot open document</h2><p class="error">{error}</p></div></div>
  {:else if phase === 'gate'}
    <div class="center">
      <form class="card narrow" onsubmit={unlock}>
        <h2>Confirm your identity</h2>
        <p class="muted">To open <b>{templateName}</b>, please enter your full name exactly as you registered it.</p>
        <div class="field">
          <label for="nm">Full name</label>
          <!-- svelte-ignore a11y_autofocus -->
          <input id="nm" bind:value={nameInput} autocomplete="name" autofocus required minlength="3" />
        </div>
        {#if error}<div class="error">{error}</div>{/if}
        <button class="primary" type="submit" disabled={unlocking || nameInput.trim().length < 3}>{unlocking ? 'Checking…' : 'Continue'}</button>
      </form>
    </div>
  {:else if form && review}
    <div class="column wide">
      <div class="card">
        <h2 id="review-title" tabindex="-1">Check your document</h2>
        <p class="muted" style="margin:0">This is the PDF with your entries. Nothing has been submitted yet.</p>
      </div>
      <PdfViewer doc={review} />
      <div class="card submit-card pinned">
        {#if submitError}<div class="error" role="alert">{submitError}</div>{/if}
        {@render consent()}
        <div class="row">
          <button onclick={backToEditing} disabled={submitting}>← Back to edit</button>
          <button class="primary grow" onclick={submit} disabled={submitting}>{submitting ? 'Submitting…' : form.status === 'pending' ? 'Accept & sign' : 'Accept & submit'}</button>
        </div>
      </div>
    </div>
  {:else if form}
    <div class={['column', { wide: mode === 'pdf' || !openSections.length }]} bind:this={formPanel}>
      <div class="card">
        <h2>{form.template.name}</h2>
        {#if form.template.description}<p class="muted">{form.template.description}</p>{/if}
        <div class="row small">
          <span class="badge {form.status}">{form.status}</span>
          {#if form.completed_at}<span class="muted">signed {fmtDate(form.completed_at)}</span>{/if}
          {#if form.valid_until}<span class="muted">· valid until {fmtDate(form.valid_until)}</span>{/if}
        </div>
        {#if justSubmitted}
          <div class="success" role="status" tabindex="-1" bind:this={confirmation}>Thank you, {form.person_name}! Your entries were saved.</div>
        {/if}
        {#if form.can_continue}
          <p class="muted" style="margin:10px 0">Every section of this document is signed. You can continue on a new one. This one stays valid.</p>
          <button class={{ primary: !returnTo }} onclick={continueDocument} disabled={continuing}>{continuing ? 'Opening…' : 'Continue on a new document'}</button>
        {/if}
        {#if returnTo && form.status !== 'pending'}
          <button class="primary" style="width:100%;margin-top:8px" onclick={nextPerson}>Done — next person</button>
        {/if}
        {#if form.status !== 'pending'}
          <div class="row" style="margin-top:8px">
            <button class="small" onclick={() => (previewing = true)}>👁 View signed PDF</button>
            <button class="small" onclick={downloadSigned}>⬇ Download</button>
          </div>
        {/if}
        {#if openSections.length}
          <div class="modes" role="group" aria-label="How to fill in the document">
            <button aria-pressed={mode === 'form'} onclick={() => setMode('form')}>Text boxes</button>
            <button aria-pressed={mode === 'pdf'} onclick={() => setMode('pdf')}>Fill in on the PDF</button>
          </div>
        {/if}
      </div>

      {#if doneSections.length}
        <div class="card">
          <h3>Completed</h3>
          {#each doneSections as s (s.id)}
            <div class="sec done">✓ {unnamed ? 'Signed' : s.name} <span class="muted small">{fmtDateTime(form.sections[s.id]?.at)}</span></div>
          {/each}
        </div>
      {/if}

      {#if form.status === 'expired'}
        <div class="card"><p class="error">This document has expired. Please request a new link.</p></div>
      {:else if !openSections.length && !form.can_continue}
        <div class="card"><p class="muted" style="margin:0">{form.status === 'completed' ? 'This document is complete.' : 'No fields are available to fill in.'}</p></div>
      {/if}

      {#if mode === 'form'}
        {#each [...openRequired, ...visibleOptional] as s (s.id)}
          <div class={['card sec-card', { inactive: !active[s.id] }]}>
            {#if !unnamed || !s.required}
              <div class="row">
                {#if !unnamed}<h3 class="grow" style="margin:0">{s.name}</h3>{/if}
                {#if s.required}
                  <span class="badge pending">required</span>
                {:else}
                  <label class="inline"><input type="checkbox" bind:checked={active[s.id]} /> fill now</label>
                {/if}
              </div>
            {/if}
            {#if active[s.id]}
              <div class="fields">
                {#each fieldsOf(s.id) as f (f.id)}
                  <div class="field">
                    {#if f.type === 'checkbox'}
                      <label class="inline"><input id="in-{f.id}" type="checkbox" checked={input[f.id] === CHECKED} onchange={(e) => (input[f.id] = e.currentTarget.checked ? CHECKED : '')} /> <span>{f.name}{#if f.required}<span class="req"> *</span>{/if}</span></label>
                    {:else}
                      <label for="in-{f.id}">{f.name}{#if f.required && !f.autofill}<span class="req"> *</span>{/if}</label>
                      {#if f.autofill}
                        <div class="auto-val">{autofillPreview(f)} <span class="muted small">(filled automatically)</span></div>
                      {:else if f.type === 'signature'}
                        {#if input[f.id]}
                          <div class="sig-preview"><img class="signature" src={input[f.id]} alt="signature" /><button class="small" id="in-{f.id}" onclick={() => (padFor = f)}>Redo</button><button class="small ghost" onclick={() => delete input[f.id]}>Remove</button></div>
                        {:else}
                          <button id="in-{f.id}" class="sign-btn" onclick={() => (padFor = f)}>✍ Click to sign</button>
                        {/if}
                      {:else if f.type === 'date'}
                        <div class="row"><DateInput id="in-{f.id}" bind:value={input[f.id]} /><button class="small" onclick={() => (input[f.id] = localToday())}>Today</button></div>
                      {:else if f.type === 'number'}
                        <input id="in-{f.id}" type="number" step="any" min={f.min} max={f.max} placeholder={f.placeholder} value={input[f.id] ?? ''} oninput={(e) => (input[f.id] = e.currentTarget.value)} />
                      {:else if f.type === 'select'}
                        <select id="in-{f.id}" bind:value={input[f.id]}>
                          <option value="">— select —</option>
                          {#each f.options ?? [] as o}<option value={o}>{o}</option>{/each}
                        </select>
                      {:else}
                        <input id="in-{f.id}" type="text" placeholder={f.placeholder} bind:value={input[f.id]} />
                      {/if}
                    {/if}
                  </div>
                {/each}
              </div>
            {/if}
          </div>
        {/each}
        {#if openOptional.length > visibleOptional.length}
          <button class="ghost" onclick={() => (showOptional += 3)}>+ Show more sections ({openOptional.length - visibleOptional.length} left)</button>
        {/if}
      {/if}

      {#if mode === 'pdf' || !openSections.length}
        {#if openOptional.length}
          <div class="card row">
            <span class="small muted">Click a dashed field to add an optional section.</span>
            {#each openOptional.filter((s) => active[s.id]) as s (s.id)}
              <button class="small" aria-label="Leave out {s.name}" onclick={() => (active[s.id] = false)}>{s.name} ✕</button>
            {/each}
          </div>
        {/if}
        <main>
          {#if docError}
            <p class="error" role="alert">{docError} <button class="small" onclick={showDocument}>Retry</button></p>
          {:else if doc}
            <PdfViewer {doc}>
              {#snippet overlay(page)}
                {#each form!.template.fields.filter((f) => f.page === page.index) as f (f.id)}
                  {const stored = $derived(form!.values[f.id])}
                  {#if isEditable(f)}
                    <div class={['box editable', { required: f.required }]} style={boxStyle(f)} style:font-size="{fontSize(f, page)}cqw" title={f.name}>
                      {@render cell(f)}
                    </div>
                  {:else if !stored && canFill(f)}
                    <button type="button" class="box openable" style={boxStyle(f)} title={f.name} aria-label="Fill in {f.name}" onclick={() => focusField(f)}></button>
                  {:else}
                    <div class="box" style={boxStyle(f)} style:font-size="{fontSize(f, page)}cqw">
                      {#if stored?.image}<img src={stored.image} alt="signature" />
                      {:else if stored && f.type === 'checkbox'}{@render check()}
                      {:else if stored}<span>{stored.display ?? stored.value}</span>
                      {:else if f.autofill && active[f.section]}<span class="auto">{autofillPreview(f)}</span>{/if}
                    </div>
                  {/if}
                {/each}
              {/snippet}
            </PdfViewer>
          {:else}
            <p class="muted">Loading PDF…</p>
          {/if}
        </main>
      {/if}

      {#if openSections.length}
        <div class="card submit-card" bind:this={submitCard}>
          {#if submitError}<div class="error">{submitError}</div>{/if}
          {#if mode === 'form'}
            <p class="small muted">Next you see the finished PDF. You sign it only after you accept it there.</p>
            <button class="primary" style="width:100%" onclick={openReview} disabled={preparing || activeCount === 0}>{preparing ? 'Preparing PDF…' : 'Review document'}</button>
          {:else}
            {@render consent()}
            <button class="primary" style="width:100%" onclick={submit} disabled={submitting || activeCount === 0}>{submitting ? 'Submitting…' : form.status === 'pending' ? 'Sign & submit' : 'Submit entries'}</button>
          {/if}
        </div>
      {/if}
      {#if error}<div class="error" role="alert">{error}</div>{/if}
    </div>
    {#if openSections.length && !justSubmitted}
      <div class={['jump-bar', { away: submitVisible, always: mode === 'pdf' }]}>
        {#if requiredFields.length}<span class="small muted" aria-live="polite">{requiredComplete} of {requiredFields.length} required fields complete</span>{/if}
        <button class="primary" onclick={jumpToForm}>{jumpLabel} ↓</button>
      </div>
    {/if}
  {/if}
</div>

{#if padFor}
  <SignaturePad
    title={padFor.name}
    oncancel={() => (padFor = null)}
    onsave={async (d) => {
      const fieldId = padFor!.id;
      input[fieldId] = d;
      padFor = null;
      toast('Signature added');
      await tick();
      document.getElementById(`in-${fieldId}`)?.focus({ preventScroll: true });
    }}
  />
{/if}


{#if previewing}
  <PdfPreview title="Signed document — {templateName || 'Document'}" load={fetchSigned} onclose={() => (previewing = false)} />
{/if}

<style>
  .sign-page { min-height: 100vh; }
  header { display: flex; flex-wrap: wrap; gap: 10px; align-items: center; justify-content: space-between; background: var(--panel); border-bottom: 1px solid var(--border); padding: 12px 20px; }
  .brand { font-weight: 600; }
  .center { display: flex; justify-content: center; padding: 60px 16px; }
  .narrow { width: min(440px, 100%); }
  .column { display: flex; flex-direction: column; gap: 16px; width: min(680px, 100%); margin: 0 auto; padding: 20px; }
  .column.wide { width: min(1040px, 100%); }
  .column > .card { margin: 0; }
  .modes { display: flex; gap: 4px; margin-top: 14px; padding: 4px; border-radius: var(--radius); background: var(--chip); }
  .modes button { flex: 1; border-color: transparent; background: transparent; }
  .modes button[aria-pressed='true'] { background: var(--panel); border-color: var(--border); box-shadow: var(--shadow); }
  .jump-bar { position: fixed; bottom: 0; left: 0; right: 0; z-index: 30; display: none; flex-direction: column; align-items: center; gap: 6px; padding: 10px 16px calc(10px + env(safe-area-inset-bottom)); background: var(--panel); border-top: 1px solid var(--border); box-shadow: var(--shadow); }
  .jump-bar.always { display: flex; }
  .jump-bar button { width: min(420px, 100%); }
  @media (max-width: 900px) {
    .sign-page { padding-bottom: calc(108px + env(safe-area-inset-bottom)); }
    .jump-bar { display: flex; }
    .column { padding: 10px; }
  }
  .jump-bar.away { display: none; }
  .box {
    position: absolute; padding: 0; border: 0; border-radius: 2px; background: transparent;
    display: flex; align-items: center; overflow: hidden; color: #111; line-height: 1.15;
    font-family: Helvetica, Arial, sans-serif; font-weight: 400; cursor: default; justify-content: flex-start;
  }
  .box.editable { background: rgba(47, 91, 211, 0.12); outline: 1.5px solid rgba(47, 91, 211, 0.7); }
  .box.editable.required { outline-color: rgba(214, 120, 0, 0.85); background: rgba(255, 170, 0, 0.12); }
  .box.editable:focus-within { background: #fff; outline-width: 2.5px; }
  .box.openable { background: rgba(120, 130, 150, 0.08); outline: 1px dashed rgba(120, 130, 150, 0.5); cursor: pointer; }
  .box .cell {
    width: 100%; height: 100%; min-width: 0; min-height: 0; margin: 0; padding: 0 2px; border: 0; border-radius: 0; outline: none;
    background: transparent; color: #111; font: inherit; display: flex; align-items: center; justify-content: flex-start; color-scheme: light;
  }
  .box button.cell { cursor: pointer; justify-content: center; }
  .box .cell::placeholder { color: rgba(47, 91, 211, 0.75); }
  .box img { max-width: 100%; max-height: 100%; margin: auto; display: block; }
  .box .check { width: 100%; height: 100%; }
  .box .check path { fill: none; stroke: #111; stroke-width: 11; stroke-linecap: round; stroke-linejoin: round; }
  .box span { white-space: nowrap; overflow: hidden; text-overflow: ellipsis; padding: 0 2px; }
  .box .ph { color: rgba(47, 91, 211, 0.85); font-size: 0.9em; }
  .box .auto { color: #444; }
  .sec { padding: 4px 0; }
  .sec.done { color: var(--ok); }
  .sec-card.inactive { opacity: 0.8; }
  .fields { margin-top: 12px; }
  .req { color: var(--warn); }
  .sign-btn { width: 100%; height: 64px; border-style: dashed; color: var(--accent-text); }
  .sig-preview { display: flex; flex-wrap: wrap; min-width: 0; align-items: center; gap: 8px; border: 1px solid var(--border); border-radius: var(--radius); padding: 6px; }
  .sig-preview img { height: 48px; max-width: 100%; min-width: 0; flex: 1 1 100%; object-fit: contain; object-position: left; }
  .auto-val { padding: 6px 0; }
  .submit-card.pinned { position: sticky; bottom: 0; z-index: 5; box-shadow: 0 -6px 20px rgba(0, 0, 0, 0.18); }
  #review-title:focus { outline: none; }
</style>

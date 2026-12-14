import { admin } from './api';

export const pageSize = 50;

export function pagedList<T extends { id: string }>(cursorKey: (item: T) => string, { eager = false } = {}) {
  let items = $state<T[]>([]);
  let loading = $state(true);
  let error = $state('');
  let page = $state(1);
  let hasMore = $state(false);
  let nextPath: string | null = null;
  let generation = 0;

  async function load(path: string, resetPage = true) {
    const current = ++generation;
    if (resetPage) {
      page = 1;
      items = [];
    }
    loading = true;
    error = '';
    hasMore = false;
    nextPath = null;
    const url = new URL(path, location.origin);
    url.searchParams.set('limit', String(pageSize));
    const seen = new Set<string>();
    let buffered: T[] = [];
    let published = false;
    try {
      while (current === generation) {
        const batch = await admin.get<T[]>(url.pathname + url.search);
        if (current !== generation) return;
        for (const item of batch) {
          if (!seen.has(item.id)) buffered.push(item);
          seen.add(item.id);
        }
        const done = batch.length < pageSize;
        // Keep the current page visible while refreshing after a change.
        if (published) items.push(...buffered);
        else if (done || buffered.length >= page * pageSize) {
          items = buffered;
          published = true;
        }
        if (published) buffered = [];
        if (done) {
          hasMore = false;
          nextPath = null;
          page = Math.min(page, Math.max(1, Math.ceil(items.length / pageSize)));
          break;
        }
        const last = batch[batch.length - 1];
        url.searchParams.set('after_key', cursorKey(last));
        url.searchParams.set('after_id', last.id);
        nextPath = url.pathname + url.search;
        hasMore = true;
        if (published && !eager) break;
        await new Promise((resolve) => setTimeout(resolve, 0));
      }
    } catch (e) {
      if (current === generation) error = e instanceof Error ? e.message : String(e);
    } finally {
      if (current === generation) loading = false;
    }
  }

  async function changePage(value: number) {
    if (value < 1 || loading) return;
    if ((value - 1) * pageSize < items.length) {
      page = value;
      return;
    }
    if (!nextPath) return;
    const current = generation;
    const path = nextPath;
    loading = true;
    error = '';
    try {
      const batch = await admin.get<T[]>(path);
      if (current !== generation) return;
      const seen = new Set(items.map((item) => item.id));
      items.push(...batch.filter((item) => !seen.has(item.id)));
      hasMore = batch.length === pageSize;
      if (hasMore) {
        const last = batch[batch.length - 1];
        const url = new URL(path, location.origin);
        url.searchParams.set('after_key', cursorKey(last));
        url.searchParams.set('after_id', last.id);
        nextPath = url.pathname + url.search;
      } else nextPath = null;
      page = Math.min(value, Math.max(1, Math.ceil(items.length / pageSize)));
    } catch (e) {
      if (current === generation) error = e instanceof Error ? e.message : String(e);
    } finally {
      if (current === generation) loading = false;
    }
  }

  return {
    get items() { return items; },
    get loading() { return loading; },
    get error() { return error; },
    get page() { return page; },
    get hasMore() { return hasMore; },
    set page(value: number) { page = value; },
    changePage,
    load,
    cancel() { generation++; },
  };
}

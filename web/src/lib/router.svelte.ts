// Minimal history-API router.
export const route = $state({ path: location.pathname, query: new URLSearchParams(location.search) });

let leaveGuard: (() => string | null) | null = null;

/** Registers the page's check for unsaved work: it returns the question to ask before the
 * page is left, or null. Returns the function that removes it. */
export function guardLeaving(question: () => string | null) {
  leaveGuard = question;
  return () => {
    if (leaveGuard === question) leaveGuard = null;
  };
}

export const hasUnsavedWork = () => !!leaveGuard?.();

function mayLeave(path: string) {
  const question = path === route.path ? null : leaveGuard?.();
  return !question || confirm(question);
}

export function navigate(to: string, replace = false) {
  if (!mayLeave(new URL(to, location.origin).pathname)) return;
  if (replace) history.replaceState(null, '', to);
  else history.pushState(null, '', to);
  const u = new URL(to, location.origin);
  route.path = u.pathname;
  route.query = u.searchParams;
  window.scrollTo(0, 0);
}

window.addEventListener('popstate', () => {
  if (!mayLeave(location.pathname)) {
    // the browser has already moved; put the page's address back
    const query = route.query.toString();
    history.pushState(null, '', route.path + (query ? `?${query}` : ''));
    return;
  }
  route.path = location.pathname;
  route.query = new URLSearchParams(location.search);
});

// Intercept clicks on internal links.
document.addEventListener('click', (e) => {
  const a = (e.target as HTMLElement).closest('a');
  if (!a || a.target || a.hasAttribute('download') || e.metaKey || e.ctrlKey || e.shiftKey || e.button !== 0) return;
  const href = a.getAttribute('href');
  if (!href || !href.startsWith('/') || href.startsWith('/api/') || href.startsWith('/auth/') || a.hasAttribute('data-external')) return;
  e.preventDefault();
  navigate(href);
});

import type { CurrentUser } from './api';

export const session = $state({
  user: null as CurrentUser | null, exportDir: '', publicUrl: '', version: '',
});
export const isAdmin = () => session.user?.role === 'admin';

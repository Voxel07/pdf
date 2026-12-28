import { raiseToasts } from './toast.svelte';

/** Native modality traps focus, supports Escape, and returns focus to the opener. */
export const modal = (onclose: () => void) => (dialog: HTMLDialogElement) => {
  const opener = document.activeElement instanceof HTMLElement ? document.activeElement : null;
  const cancel = (event: Event) => { event.preventDefault(); onclose(); };
  const backdrop = (event: MouseEvent) => {
    if (event.target !== dialog) return;
    const rect = dialog.getBoundingClientRect();
    if (event.clientX < rect.left || event.clientX > rect.right || event.clientY < rect.top || event.clientY > rect.bottom) onclose();
  };
  dialog.addEventListener('cancel', cancel);
  dialog.addEventListener('click', backdrop);
  dialog.showModal();
  raiseToasts();
  return () => {
    dialog.removeEventListener('cancel', cancel);
    dialog.removeEventListener('click', backdrop);
    dialog.close();
    if (opener?.isConnected) opener.focus({ preventScroll: true });
  };
};

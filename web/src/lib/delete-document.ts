import { admin, type SubmissionSummary } from './api';
import { attempt } from './toast.svelte';

/** Asks, then deletes a document with everything recorded for it. True once it is gone. */
export async function deleteDocument(s: Pick<SubmissionSummary, 'id' | 'template_name' | 'person_name'>): Promise<boolean> {
  if (!confirm(`Permanently delete "${s.template_name}" of ${s.person_name}, including its values, signatures, signing link, and audit trail?`)) return false;
  return attempt(() => admin.del(`/submissions/${s.id}`), `Deleted "${s.template_name}" of ${s.person_name}`);
}

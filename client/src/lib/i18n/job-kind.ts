import { m } from '#lib/paraglide/messages.js';

/** Labels of the job kinds the server runs. */
export const JOB_KIND_LABELS: Record<string, () => string> = {
	account_removal: () => m.job_kind_account_removal(),
	mails_read: () => m.job_kind_mails_read(),
	mails_lock: () => m.job_kind_mails_lock(),
	mails_move: () => m.job_kind_mails_move(),
	mails_move_undo: () => m.job_kind_mails_move_undo(),
	history_index: () => m.job_kind_history_index(),
	resync: () => m.job_kind_resync()
};

/** The translated label of a job kind, or the raw kind when it has none. */
export function jobKindLabel(
	kind: string,
	labels: Record<string, () => string> = JOB_KIND_LABELS
): string {
	return Object.hasOwn(labels, kind) ? labels[kind]() : kind;
}

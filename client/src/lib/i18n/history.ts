import { m } from '#lib/paraglide/messages.js';
import type { components } from '../api/schema';
import { formatDateTime, formatNumber } from './format';
import { locale } from './locale.svelte';

type Schemas = components['schemas'];

/** By the codes of `history.error`; the server may add some. */
const ERRORS: Record<string, () => string> = {
	reconnect: () => m.import_error_reconnect(),
	unavailable: () => m.import_error_unavailable(),
	listing_failed: () => m.import_error_listing(),
	too_many_failures: () => m.import_error_failures(),
	mails_failed: () => m.import_error_mails(),
	listing_cut: () => m.import_error_cut()
};

export interface HistoryStatus {
	text: string | null;
	error: string | null;
}

/** Where the import of an account's history stands. `job`: that of the running pass, once known. */
export function historyStatus(
	{ history, history_enabled: on, status }: Schemas['AccountDto'],
	job: Schemas['JobDto'] | undefined,
	now: Date,
	/** The server imports one account at a time. */
	otherRuns = false
): HistoryStatus {
	const number = (value: number) => formatNumber(value, locale.current);
	if (history.running) {
		// The error is that of the pass before.
		if (!on) return { text: m.import_stopping(), error: null };
		// The total comes once the mailbox is listed.
		const text = job?.total
			? m.import_progress({ done: number(job.done), total: number(job.total) })
			: m.import_running();
		return { text, error: null };
	}
	const parts: string[] = [];
	if (history.indexed === 1) parts.push(m.import_imported_one());
	else if (history.indexed > 1) parts.push(m.import_imported({ count: number(history.indexed) }));
	else if (on && history.done_at !== null && history.error === null) parts.push(m.import_nothing());
	if (on && history.next_run_at !== null) {
		parts.push(
			new Date(history.next_run_at) > now
				? m.import_next({ when: formatDateTime(history.next_run_at, locale.current) })
				: otherRuns
					? m.import_waiting()
					: m.import_soon()
		);
	}
	const code = on ? history.error : null;
	// The code stays until the next pass, and the account may have been connected again since.
	if (code === 'reconnect' && status === 'connected')
		return { text: parts.join(' ') || null, error: m.import_error_refused() };
	return {
		text: parts.join(' ') || null,
		error:
			code === null ? null : Object.hasOwn(ERRORS, code) ? ERRORS[code]() : m.import_error_other()
	};
}

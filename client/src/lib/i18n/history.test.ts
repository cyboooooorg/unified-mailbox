import { beforeEach, describe, expect, it } from 'vitest';
import type { components } from '../api/schema';
import { historyStatus } from './history';
import { locale } from './locale.svelte';

type Schemas = components['schemas'];
type History = Schemas['HistoryDto'];

const NOW = new Date(2027, 0, 1, 14, 0);
const LATER = new Date(2027, 0, 2, 15, 30).toISOString();
const DONE = new Date(2027, 0, 1, 15, 30).toISOString();

const account = (history: Partial<History>, history_enabled = true) =>
	({
		status: 'needs_reconnect',
		history_enabled,
		history: {
			running: false,
			job_id: null,
			indexed: 0,
			last_run_at: null,
			done_at: null,
			next_run_at: null,
			error: null,
			...history
		}
	}) as Schemas['AccountDto'];
const job = (over: Partial<Schemas['JobDto']>) =>
	({ id: 9, kind: 'history_index', done: 0, failed: 0, total: null, ...over }) as Schemas['JobDto'];
const status = (given: Schemas['AccountDto'], of?: Schemas['JobDto']) => {
	const { text, error } = historyStatus(given, of, NOW);
	// Intl puts a narrow space before PM.
	return { text: text?.replaceAll('\u202f', ' ') ?? null, error };
};

beforeEach(() => locale.set('en'));

describe('historyStatus', () => {
	it('says nothing of an import never asked for', () => {
		expect(status(account({}, false))).toEqual({ text: null, error: null });
	});

	it.each([
		['whose job is not known yet', undefined, 'Importing…'],
		['that lists the mailbox', job({}), 'Importing…'],
		// The server counts a mail that failed in both.
		['that reads', job({ done: 1200, failed: 3, total: 8431 }), 'Importing: 1,200 of 8,431'],
		['that finds nothing to read', job({ total: 0 }), 'Importing…']
	])('follows a pass %s, without the error of the one before', (_, of, text) => {
		const running = account({ running: true, job_id: 9, error: 'unavailable', indexed: 40 });
		expect(status(running, of)).toEqual({ text, error: null });
	});

	it('says that a pass stops once it is turned off', () => {
		const stopping = account({ running: true, job_id: 9, error: 'unavailable' }, false);
		expect(status(stopping, job({ done: 1, total: 5 }))).toEqual({
			text: 'The import is stopping…',
			error: null
		});
	});

	it.each<[string, Partial<History>, boolean, string | null]>([
		[
			'many mails, and the next pass',
			{ indexed: 1234, done_at: DONE, next_run_at: LATER },
			true,
			'1,234 mails imported. Next pass: Jan 2, 2027, 3:30 PM.'
		],
		['one mail', { indexed: 1 }, true, '1 mail imported.'],
		['no mail', { done_at: DONE }, true, 'No older mail to import.'],
		['a pass due', { next_run_at: NOW.toISOString() }, true, 'The import is about to start.'],
		['nothing of an empty pass once it is off', { done_at: DONE }, false, null],
		['what stays once it is off', { indexed: 7, done_at: DONE }, false, '7 mails imported.']
	])('says %s', (_, history, on, text) => {
		expect(status(account(history, on))).toEqual({ text, error: null });
	});

	it('does not say that there was no mail when the pass met a problem', () => {
		expect(status(account({ done_at: DONE, error: 'mails_failed' })).text).toBeNull();
	});

	it.each([
		['reconnect', 'Reconnect this account to go on with the import.'],
		['unavailable', 'The mailbox stopped answering.'],
		['listing_failed', 'The list of mails could not be read.'],
		['too_many_failures', 'Too many mails could not be read: the import stopped.'],
		['mails_failed', 'Some mails could not be imported.'],
		['listing_cut', 'The mailbox is too large: only a part is imported.'],
		['invented', 'The last import did not finish.'],
		['toString', 'The last import did not finish.']
	])('gives the problem %s, unless it is off', (code, text) => {
		const error = code as History['error'];
		expect(status(account({ error })).error).toBe(text);
		expect(status(account({ error }, false)).error).toBeNull();
	});

	it('waits for the pass of another account, without hiding an hour to come', () => {
		const due = account({ next_run_at: NOW.toISOString() });
		expect(historyStatus(due, undefined, NOW, true).text).toBe(
			"The import waits for the end of another account's."
		);
		const later = historyStatus(account({ next_run_at: LATER }), undefined, NOW, true);
		expect(later.text).toMatch(/^Next pass: /);
	});

	it('does not ask to reconnect an account that is connected', () => {
		const given = { ...account({ error: 'reconnect' }), status: 'connected' as const };
		expect(status(given).error).toBe('The mailbox refused access to the last import.');
	});

	it('speaks French', () => {
		locale.set('fr');
		const given = account({ indexed: 2, next_run_at: LATER });
		expect(status(given).text).toBe('2 mails importés. Prochain passage : 2 janv. 2027, 15:30.');
	});
});

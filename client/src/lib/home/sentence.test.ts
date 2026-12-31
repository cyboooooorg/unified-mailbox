import { describe, expect, it } from 'vitest';
import type { components } from '../api/schema';
import type { HomeData } from './load';
import { homeFilters } from './numbers';
import { sentenceOf, warningsOf } from './sentence';

type Account = components['schemas']['AccountDto'];

const account = (over: Partial<Account> = {}) =>
	({
		id: 1,
		email: 'ann@example.com',
		status: 'connected',
		last_error: null,
		last_sync_at: '2026-12-28T09:00:00Z',
		prune: null,
		...over
	}) as Account;

function home(over: Partial<HomeData> = {}): HomeData {
	return {
		at: new Date('2026-12-28T10:00:00Z'),
		accounts: [account()],
		tags: [],
		sync: { next_sync_at: null, paused: false, running: false, waiting: 0 },
		pausedUntil: null,
		filters: homeFilters(['important', 'work']),
		attention: { total: 0, mails: [] },
		toReply: { total: 0, mails: [] },
		unanswered: { total: 0, mails: [] },
		toRead: 0,
		sorted: { total: 0, tags: [] },
		spam: 0,
		phishing: 0,
		failed: 0,
		...over
	};
}
const sync = (over: Partial<HomeData['sync']>) => ({ ...home().sync, ...over });

const now = new Date('2026-12-28T10:00:00Z');
const reconnect = account({ status: 'needs_reconnect', last_error: 'outlook_invalid_grant' });
const outOfReach = account({ last_error: 'provider_unavailable' });
const suspended = account({
	email: 'bob@example.org',
	prune: {
		status: 'suspended',
		at: '2026-12-28T09:00:00Z',
		kept: 1100,
		missing: 240,
		removed: 0,
		waiting: 0,
		accepted: null,
		total: 0
	}
});
const neverSynced = account({ last_sync_at: null });

describe('the sentence', () => {
	/** Each case, with every later one true as well: the first that applies wins. */
	const cases: [string, Partial<HomeData>][] = [
		['to_reply', { toReply: { total: 2, mails: [] } }],
		['so_far', { sync: sync({ paused: true }) }],
		['first_sync', { accounts: [reconnect, neverSynced] }],
		['unsorted', { failed: 2 }],
		['waiting', { sync: sync({ paused: true, waiting: 3 }) }],
		['attention', { attention: { total: 2, mails: [] } }],
		['no_tag', { filters: homeFilters(['work']) }],
		['no_account', { accounts: [] }]
	];
	it.each(cases.map(([kind], at) => [kind, at] as const))('is %s before the next', (kind, at) => {
		const all = Object.assign({}, ...cases.slice(0, at + 1).map(([, over]) => over)) as object;
		// Only the last case may be said when the numbers are old.
		expect(sentenceOf(home(all), kind !== 'to_reply').kind).toBe(kind);
	});

	it('says how many', () => {
		expect(sentenceOf(home({ attention: { total: 2, mails: [] } }), false)).toEqual({
			kind: 'attention',
			count: 2
		});
		expect(sentenceOf(home({ sync: sync({ waiting: 3 }) }), false)).toEqual({
			kind: 'waiting',
			count: 3
		});
	});

	it('says nothing is left when the server knows it', () => {
		expect(sentenceOf(home(), false).kind).toBe('nothing');
	});

	it.each([
		['an account must reconnect', { accounts: [account(), reconnect] }, false],
		['an account is out of reach', { accounts: [account(), outOfReach] }, false],
		// Never reached at all: the first sync is not "not finished", it cannot start.
		['a new account is out of reach', { accounts: [{ ...outOfReach, last_sync_at: null }] }, false],
		// It will not be synced before it is connected again.
		[
			'a new account must reconnect',
			{ accounts: [{ ...reconnect, last_error: null, last_sync_at: null }] },
			false
		],
		[
			'the last sync failed for a reason unknown here',
			{ accounts: [account({ last_error: 'new_one' })] },
			false
		],
		['the sync is paused', { sync: sync({ paused: true }) }, false],
		['the numbers are old', {}, true]
	])('does not say it when %s', (_, over, stale) => {
		expect(sentenceOf(home(over), stale).kind).toBe('so_far');
	});

	it.each(['classifier_paused', 'mails_failed', 'locks_failed'])(
		'still says it after %s, which read the mailbox',
		(last_error) => {
			const data = home({ accounts: [account({ last_error })] });
			expect(sentenceOf(data, false).kind).toBe('nothing');
			expect(warningsOf(data, now, 'nothing')).toEqual({ toDo: [], toKnow: [] });
		}
	);
});

describe('the warnings', () => {
	it('are none when all is well', () => {
		const data = home({ attention: { total: 2, mails: [] }, spam: 4 });
		expect(warningsOf(data, now, 'attention')).toEqual({ toDo: [], toKnow: [] });
	});

	it('set apart what asks for an action, each in order', () => {
		const data = home({
			accounts: [outOfReach, reconnect, suspended],
			sync: sync({ paused: true, waiting: 3 }),
			pausedUntil: '2026-12-28T10:30:00Z',
			failed: 2,
			phishing: 1
		});
		expect(warningsOf(data, now, 'attention')).toEqual({
			toDo: [
				{ kind: 'reconnect', email: 'ann@example.com' },
				{ kind: 'phishing', count: 1 },
				{ kind: 'paused' },
				{ kind: 'prune', email: 'bob@example.org' }
			],
			toKnow: [
				{ kind: 'out_of_reach', email: 'ann@example.com' },
				{ kind: 'waiting', count: 3, until: '2026-12-28T10:30:00Z' },
				{ kind: 'failed', count: 2 }
			]
		});
	});

	it.each([
		['that the user confirmed', { accepted: 240 }],
		['of a mailbox read in part', { status: 'skipped' as const }]
	])('say nothing of missing mails %s', (_, over) => {
		const prune = { ...suspended.prune!, ...over };
		const data = home({ accounts: [{ ...suspended, prune }] });
		expect(warningsOf(data, now, 'nothing')).toEqual({ toDo: [], toKnow: [] });
	});

	it('leave out the end of a pause that is over', () => {
		const data = home({ sync: sync({ waiting: 3 }), pausedUntil: '2026-12-28T09:59:00Z' });
		expect(warningsOf(data, now, 'attention').toKnow).toEqual([
			{ kind: 'waiting', count: 3, until: null }
		]);
	});

	it('do not repeat the mails that the sentence says are waiting', () => {
		const data = home({ sync: sync({ waiting: 3 }), failed: 2 });
		expect(warningsOf(data, now, 'waiting').toKnow).toEqual([{ kind: 'failed', count: 2 }]);
	});

	it('say nothing under that sentence of a pause that is over', () => {
		const data = home({ sync: sync({ waiting: 3 }), pausedUntil: '2026-12-28T09:59:00Z' });
		expect(warningsOf(data, now, 'waiting').toKnow).toEqual([]);
	});

	it('still say until when Claude is paused under that sentence', () => {
		const until = '2026-12-28T10:30:00Z';
		const data = home({ sync: sync({ waiting: 3 }), pausedUntil: until });
		expect(warningsOf(data, now, 'waiting').toKnow).toEqual([{ kind: 'claude_paused', until }]);
	});
});

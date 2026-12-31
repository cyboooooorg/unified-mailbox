import type { components } from '../api/schema';
import { pruneState } from '../accounts/prune';
import type { HomeData } from './load';

type Account = components['schemas']['AccountDto'];

/** What the last sync says when the mails were read all the same. */
const READ_ANYWAY = [null, 'classifier_paused', 'mails_failed', 'locks_failed'];

const mustReconnect = (account: Account) => account.status === 'needs_reconnect';
const outOfReach = (account: Account) => !READ_ANYWAY.includes(account.last_error);

export type Sentence =
	| { kind: 'no_account' | 'no_tag' | 'unsorted' | 'first_sync' | 'so_far' | 'nothing' }
	| { kind: 'attention' | 'waiting' | 'to_reply'; count: number };

/**
 * What may be said, the first case that applies. "Nothing" comes last: it is only said when
 * the server knows it. `stale`: the last load failed or the server is out of
 * reach, and these numbers may be old.
 */
export function sentenceOf(data: HomeData, stale: boolean): Sentence {
	const { accounts, sync } = data;
	if (accounts.length === 0) return { kind: 'no_account' };
	if (!data.filters.attention) return { kind: 'no_tag' };
	if (data.attention.total > 0) return { kind: 'attention', count: data.attention.total };
	if (sync.waiting > 0) return { kind: 'waiting', count: sync.waiting };
	if (data.failed > 0) return { kind: 'unsorted' };
	if (accounts.some((one) => !one.last_sync_at && !mustReconnect(one) && !outOfReach(one))) {
		return { kind: 'first_sync' };
	}
	const behind = stale || sync.paused;
	if (behind || accounts.some((one) => mustReconnect(one) || outOfReach(one))) {
		return { kind: 'so_far' };
	}
	if (data.toReply.total > 0) return { kind: 'to_reply', count: data.toReply.total };
	return { kind: 'nothing' };
}

export type Warning =
	| { kind: 'reconnect' | 'out_of_reach' | 'prune'; email: string }
	| { kind: 'paused' }
	| { kind: 'waiting'; count: number; until: string | null }
	| { kind: 'claude_paused'; until: string }
	| { kind: 'failed' | 'phishing'; count: number };

export interface Warnings {
	/** Only the user can settle them: one line each. */
	toDo: Warning[];
	/** What the numbers leave out: gathered in one line. */
	toKnow: Warning[];
}

/**
 * What the user should know before trusting the rest, in the order it is shown. `said` is
 * the sentence under it: the mails it already says are waiting are not told twice.
 */
export function warningsOf(data: HomeData, now: Date, said: Sentence['kind']): Warnings {
	const { sync, pausedUntil } = data;
	const toDo: Warning[] = [];
	const toKnow: Warning[] = [];
	for (const account of data.accounts) {
		const { email } = account;
		if (mustReconnect(account)) toDo.push({ kind: 'reconnect', email });
		else if (outOfReach(account)) toKnow.push({ kind: 'out_of_reach', email });
	}
	if (data.phishing > 0) toDo.push({ kind: 'phishing', count: data.phishing });
	if (sync.paused) toDo.push({ kind: 'paused' });
	for (const account of data.accounts) {
		if (pruneState(account) === 'suspended') toDo.push({ kind: 'prune', email: account.email });
	}
	if (sync.waiting > 0) {
		const until = pausedUntil && new Date(pausedUntil) > now ? pausedUntil : null;
		if (said !== 'waiting') toKnow.push({ kind: 'waiting', count: sync.waiting, until });
		else if (until) toKnow.push({ kind: 'claude_paused', until });
	}
	if (data.failed > 0) toKnow.push({ kind: 'failed', count: data.failed });
	return { toDo, toKnow };
}

import type { components } from '../api/schema';
import type { HomeData } from './load';

type Account = components['schemas']['AccountDto'];

/** What the last sync says when the mails were read all the same. */
const READ_ANYWAY = [null, 'classifier_paused', 'mails_failed', 'locks_failed'];

const mustReconnect = (account: Account) => account.status === 'needs_reconnect';
const outOfReach = (account: Account) => !READ_ANYWAY.includes(account.last_error);

export type Sentence =
	| { kind: 'no_account' | 'no_tag' | 'unsorted' | 'first_sync' | 'so_far' | 'nothing' }
	| { kind: 'attention' | 'waiting'; count: number };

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
	return { kind: 'nothing' };
}

export type Warning =
	| { kind: 'reconnect' | 'out_of_reach'; email: string }
	| { kind: 'paused' }
	| { kind: 'waiting'; count: number; until: string | null }
	| { kind: 'failed' | 'phishing'; count: number };

/** What the user should know before trusting the rest, in the order it is shown. */
export function warningsOf(data: HomeData, now: Date): Warning[] {
	const { sync, pausedUntil } = data;
	const warnings: Warning[] = [];
	for (const account of data.accounts) {
		const { email } = account;
		if (mustReconnect(account)) warnings.push({ kind: 'reconnect', email });
		else if (outOfReach(account)) warnings.push({ kind: 'out_of_reach', email });
	}
	if (sync.paused) warnings.push({ kind: 'paused' });
	if (sync.waiting > 0) {
		const until = pausedUntil && new Date(pausedUntil) > now ? pausedUntil : null;
		warnings.push({ kind: 'waiting', count: sync.waiting, until });
	}
	if (data.failed > 0) warnings.push({ kind: 'failed', count: data.failed });
	if (data.phishing > 0) warnings.push({ kind: 'phishing', count: data.phishing });
	return warnings;
}

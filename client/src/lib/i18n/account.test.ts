import { beforeEach, describe, expect, it } from 'vitest';
import type { components } from '../api/schema';
import { accountProblem, accountSummary, consentOutcome } from './account';
import { locale } from './locale.svelte';

type Account = components['schemas']['AccountDto'];

const now = new Date('2026-01-10T10:00:00Z');

const account = (over: Partial<Account> = {}) =>
	({
		provider: 'gmail',
		status: 'connected',
		last_error: null,
		last_sync_at: '2026-01-10T09:56:00Z',
		...over
	}) as Account;

beforeEach(() => locale.set('en'));

describe('accountSummary', () => {
	it('says the provider and the last sync', () => {
		expect(accountSummary(account(), now)).toBe('Gmail, synced 4 minutes ago');
		expect(accountSummary(account({ provider: 'outlook' }), now)).toMatch(/^Outlook, /);
	});

	it('says that the first sync is to come', () => {
		expect(accountSummary(account({ provider: 'imap', last_sync_at: null }), now)).toBe(
			'IMAP, not synced yet'
		);
	});

	it('never puts a sync in the future: the clocks may differ', () => {
		expect(accountSummary(account({ last_sync_at: '2026-01-10T10:02:00Z' }), now)).toBe(
			'Gmail, synced now'
		);
	});
});

describe('accountProblem', () => {
	it('has none when the last sync went well', () => {
		expect(accountProblem(account())).toBeNull();
	});

	it.each([
		['provider_unavailable', /could not be reached/],
		['mails_failed', /Some mails/],
		['locks_failed', /locks/],
		['classifier_paused', /Sorting is paused/],
		['something_new', /last sync did not finish/],
		['toString', /last sync did not finish/]
	])('explains %s', (last_error, text) => {
		expect(accountProblem(account({ last_error }))).toMatch(text);
	});

	it('mentions the certificate for an IMAP mailbox only', () => {
		const last_error = 'provider_unavailable';
		expect(accountProblem(account({ provider: 'imap', last_error }))).toMatch(/certificate/);
		expect(accountProblem(account({ last_error }))).not.toMatch(/certificate/);
	});

	it('says why to reconnect', () => {
		const status = 'needs_reconnect';
		expect(accountProblem(account({ status, last_error: 'gmail_invalid_grant' }))).toMatch(
			/access was refused/i
		);
		expect(accountProblem(account({ status, last_error: null }))).toMatch(/access was refused/i);
		expect(accountProblem(account({ status, last_error: 'secret_undecryptable' }))).toMatch(
			/encryption key/
		);
	});
});

describe('consentOutcome', () => {
	it.each(['connected', 'reconnected'])('%s is a success', (result) => {
		expect(consentOutcome(result).ok).toBe(true);
	});

	it('explains each failure in its own words', () => {
		const results = [
			'expired',
			'denied',
			'scope_missing',
			'account_mismatch',
			'account_removing',
			'unavailable',
			'failed'
		];
		const outcomes = results.map(consentOutcome);
		expect(outcomes.every((outcome) => !outcome.ok)).toBe(true);
		expect(new Set(outcomes.map((outcome) => outcome.text)).size).toBe(results.length);
	});

	it.each([null, '', 'invented', 'constructor'])('"%s" counts as a failure', (result) => {
		expect(consentOutcome(result)).toEqual(consentOutcome('failed'));
	});
});

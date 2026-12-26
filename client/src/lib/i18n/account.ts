import { m } from '#lib/paraglide/messages.js';
import type { components } from '../api/schema';
import { formatRelative } from './format';
import { locale } from './locale.svelte';

type Account = components['schemas']['AccountDto'];
type Provider = components['schemas']['ProviderDto'];

/** Brand names, the same in every language. */
export const PROVIDER_NAMES: Record<Provider, string> = {
	gmail: 'Gmail',
	outlook: 'Outlook',
	imap: 'IMAP'
};

/** The provider and the last sync. */
export function accountSummary(account: Account, now: Date): string {
	const provider = PROVIDER_NAMES[account.provider];
	if (account.last_sync_at === null) return m.accounts_never_synced({ provider });
	// The clock of the server may be ahead of this one.
	const last = new Date(Math.min(new Date(account.last_sync_at).getTime(), now.getTime()));
	return m.accounts_synced({ provider, when: formatRelative(last, now, locale.current) });
}

/** By the codes of `last_error` on a connected account; the server may add some. */
const SYNC_PROBLEMS: Record<string, (provider: Provider) => string> = {
	provider_unavailable: (provider) =>
		provider === 'imap' ? m.accounts_error_unavailable_imap() : m.accounts_error_unavailable(),
	mails_failed: () => m.accounts_error_mails(),
	locks_failed: () => m.accounts_error_locks(),
	classifier_paused: () => m.accounts_error_classifier()
};

/** What is wrong with an account, if anything. */
export function accountProblem({ status, last_error, provider }: Account): string | null {
	if (status === 'needs_reconnect') {
		return last_error === 'secret_undecryptable'
			? m.accounts_error_key()
			: m.accounts_error_refused();
	}
	if (last_error === null) return null;
	return Object.hasOwn(SYNC_PROBLEMS, last_error)
		? SYNC_PROBLEMS[last_error](provider)
		: m.accounts_error_other();
}

/** By the `result` the server puts in the address of `/accounts/oauth`. */
const CONSENT_FAILURES: Record<string, () => string> = {
	expired: () => m.consent_expired(),
	denied: () => m.consent_denied(),
	scope_missing: () => m.consent_scope_missing(),
	account_mismatch: () => m.consent_account_mismatch(),
	account_removing: () => m.error_account_removing(),
	unavailable: () => m.consent_unavailable()
};

/** How a consent ended. */
export function consentOutcome(result: string | null): { ok: boolean; text: string } {
	if (result === 'connected') return { ok: true, text: m.consent_connected() };
	if (result === 'reconnected') return { ok: true, text: m.consent_reconnected() };
	const failure = result !== null && Object.hasOwn(CONSENT_FAILURES, result);
	return { ok: false, text: failure ? CONSENT_FAILURES[result]() : m.consent_failed() };
}

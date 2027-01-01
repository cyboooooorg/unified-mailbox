import type { components } from '../api/schema';

type Account = components['schemas']['AccountDto'];

/**
 * Where the mails gone from a mailbox stand. `suspended`: too many are missing, none is
 * forgotten until the user confirms. `confirmed`: they did, and the next resync applies it.
 */
export type PruneState = 'none' | 'skipped' | 'suspended' | 'confirmed';

export function pruneState({ prune }: Pick<Account, 'prune'>): PruneState {
	if (!prune || prune.status === 'done') return 'none';
	if (prune.status === 'skipped') return 'skipped';
	return prune.accepted !== null && prune.accepted >= prune.missing ? 'confirmed' : 'suspended';
}

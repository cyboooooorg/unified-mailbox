/** An invented audit log, for the fake server: newest first, one entry of each author. */
import type { components } from '../src/lib/api/schema';

type Entry = components['schemas']['AuditEntryDto'];

/** A word with no place to break, to find what would widen a phone. */
const LONG = 'Quarterly_accounts_of_an_invented_company_with_a_very_long_name';

export function auditPage(query: URLSearchParams): components['schemas']['AuditPageDto'] {
	const minutesAgo = (minutes: number) => new Date(Date.now() - minutes * 60_000).toISOString();
	const laptop = { kind: 'device', id: '1', label: 'Office computer', detail: null } as const;
	const entry = (id: number, over: Partial<Entry>): Entry => ({
		id,
		at: minutesAgo((10 - id) * 7),
		actor: laptop,
		resource: { kind: 'tag', id: 'work', label: 'Work' },
		account_id: null,
		action: 'updated',
		changes: null,
		details: null,
		...over
	});
	const all = [
		entry(9, { changes: { color: ['#1971c2', '#2f9e44'], name: ['Job', 'Work'] } }),
		entry(8, {
			resource: { kind: 'mail', id: '1000', label: LONG },
			action: 'classified',
			actor: {
				kind: 'claude',
				id: null,
				label: null,
				detail: { engine: 'claude_code', model: LONG, effort: 'low', served_model: null }
			},
			account_id: 1,
			changes: { category: [null, 'work'], spam_confidence: [null, 2] }
		}),
		entry(7, {
			resource: { kind: 'device', id: '2', label: 'Phone' },
			action: 'revoked'
		}),
		entry(6, {
			actor: { kind: 'mailbox', id: '1', label: 'ann@example.com', detail: null },
			resource: { kind: 'mail', id: '1000', label: 'Invented subject' },
			action: 'locked',
			account_id: 1,
			changes: { locked: [false, true] }
		}),
		entry(5, {
			actor: { kind: 'system', id: 'audit_retention', label: null, detail: null },
			resource: { kind: 'audit', id: null, label: null },
			action: 'purged',
			details: { deleted: 0, retention_days: 30 }
		})
	];
	const actor = query.get('actor');
	const resource = query.get('resource');
	const resourceId = query.get('resource_id');
	const before = Number(query.get('before') ?? Infinity);
	const items = all.filter(
		(one) =>
			(!actor || one.actor.kind === actor) &&
			(!resource || one.resource.kind === resource) &&
			(!resourceId || one.resource.id === resourceId) &&
			one.id < before
	);
	return { items, next_before: null };
}

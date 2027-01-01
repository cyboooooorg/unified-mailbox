import { expect, it } from 'vitest';
import type { components } from '../api/schema';
import { pruneState } from './prune';

type Prune = components['schemas']['PruneStateDto'];

const prune = (over: Partial<Prune>): Prune => ({
	status: 'suspended',
	at: '2026-12-31T09:00:00Z',
	kept: 1100,
	missing: 240,
	removed: 0,
	waiting: 0,
	accepted: null,
	total: 0,
	...over
});

it.each<[string, Prune | null, string]>([
	['no resync yet', null, 'none'],
	['done', prune({ status: 'done', removed: 3 }), 'none'],
	['skipped', prune({ status: 'skipped', kept: 0, missing: 0 }), 'skipped'],
	['suspended', prune({}), 'suspended'],
	['fewer accepted than missing now', prune({ accepted: 239 }), 'suspended'],
	['as many accepted', prune({ accepted: 240 }), 'confirmed'],
	['more accepted', prune({ accepted: 300 }), 'confirmed'],
	['done after a confirmation', prune({ status: 'done', accepted: 240 }), 'none']
])('says where the missing mails stand: %s', (_, given, state) => {
	expect(pruneState({ prune: given })).toBe(state);
});

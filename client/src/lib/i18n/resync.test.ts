import { afterEach, describe, expect, it } from 'vitest';
import type { components } from '../api/schema';
import { locale } from './locale.svelte';
import { resyncResult } from './resync';

type Job = components['schemas']['JobDto'];

const job = (counters: Record<string, number> | null, failed = 0): Job => ({
	id: 1,
	kind: 'resync',
	status: 'succeeded',
	done: 3,
	failed,
	total: 3,
	error: null,
	created_at: '2026-12-31T09:00:00Z',
	finished_at: '2026-12-31T09:05:00Z',
	counters
});

afterEach(() => locale.set('en'));

describe('resyncResult', () => {
	it('groups what was done', () => {
		const counters = {
			new: 1200,
			moved: 3,
			read: 5,
			gone: 2,
			back: 1,
			classified: 4,
			adopted: 6,
			labeled: 7,
			relabeled: 8,
			simulated: 9,
			pruned: 10,
			prune_waiting: 11
		};
		expect(resyncResult(job(counters))).toEqual({
			groups: [
				{
					title: 'Mails',
					items: [
						'1,200 added',
						'3 moved',
						'5 marked read or unread',
						'2 gone from their mailbox',
						'1 found again'
					]
				},
				{ title: 'Sorting', items: ['4 sorted by Claude', '6 taken from the mailbox'] },
				{
					title: 'Tags',
					items: ['7 written', '8 replaced', '9 not written (simulation)']
				},
				{
					title: 'Forgotten',
					items: ['10 gone mails', '11 to come (12 hours or more after they were found gone)']
				}
			],
			warnings: [],
			upToDate: false
		});
	});

	it.each<[string, Record<string, number>, number, string]>([
		['a failed account', {}, 1, '1 account could not be resynced.'],
		['failed accounts', {}, 2, '2 accounts could not be resynced.'],
		// These two count passes: a number would not be one of mailboxes.
		['a cut inventory', { inventory_cut: 4 }, 0, 'A mailbox could not be read whole.'],
		['a failed inventory', { inventory_failed: 1 }, 0, 'A mailbox could not be read whole.'],
		['unsorted mails', { unclassified: 2 }, 0, '2 mails could not be sorted.'],
		['failed tags', { label_failed: 1 }, 0, '1 tag could not be read or written.'],
		[
			'a cut listing of tags',
			{ label_listing_cut: 1 },
			0,
			'The tags of 1 account were read in part.'
		],
		[
			'a check without Claude',
			{ label_abandoned: 2 },
			0,
			'Claude did not answer: the sorting of 2 accounts is not finished.'
		]
	])('warns of %s', (_, counters, failed, warning) => {
		expect(resyncResult(job(counters, failed))).toEqual({
			groups: [],
			warnings: [warning],
			upToDate: false
		});
	});

	it('says once that a mailbox was not read whole', () => {
		const { warnings } = resyncResult(job({ inventory_cut: 1, inventory_failed: 1 }));
		expect(warnings).toHaveLength(1);
	});

	it('leaves out the zeros and what it does not know', () => {
		const nothing = { groups: [], warnings: [], upToDate: true };
		expect(resyncResult(job({ new: 0, invented: 3 }))).toEqual(nothing);
		expect(resyncResult(job(null))).toEqual(nothing);
	});

	it('does not say that all is well when mails wait for a confirmation', () => {
		const result = resyncResult(job({ prune_suspended: 1 }));
		expect(result).toEqual({ groups: [], warnings: [], upToDate: false });
	});

	it('agrees in French', () => {
		locale.set('fr');
		const { groups } = resyncResult(job({ new: 1, moved: 2 }));
		expect(groups).toEqual([{ title: 'Mails', items: ['1 ajouté', '2 déplacés'] }]);
	});
});

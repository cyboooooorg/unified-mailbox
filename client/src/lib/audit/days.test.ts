import { afterEach, beforeEach, describe, expect, it } from 'vitest';
import { byDay } from './days';
import type { AuditEntry } from './log.svelte';

const entry = (id: number, at: Date): AuditEntry => ({
	id,
	at: at.toISOString(),
	actor: { kind: 'system', id: 'sync', label: null, detail: null },
	resource: { kind: 'audit', id: null, label: null },
	account_id: null,
	action: 'purged',
	changes: null,
	details: null
});

let zone: string | undefined;
beforeEach(() => {
	zone = process.env.TZ;
	process.env.TZ = 'Europe/Paris';
});
afterEach(() => {
	process.env.TZ = zone;
});

const headings = (entries: AuditEntry[], now: Date) =>
	byDay(entries, now).map(({ key, named, entries }) => [key, named, entries.map(({ id }) => id)]);

describe('the days of the log', () => {
	it('cuts at the midnight of the device', () => {
		const entries = [
			entry(4, new Date(2026, 4, 10, 0, 0)),
			entry(3, new Date(2026, 4, 9, 23, 59)),
			entry(2, new Date(2026, 4, 9, 0, 0)),
			entry(1, new Date(2026, 4, 8, 23, 59))
		];
		expect(headings(entries, new Date(2026, 4, 10, 12))).toEqual([
			['2026-05-10', 'today', [4]],
			['2026-05-09', 'yesterday', [3, 2]],
			['2026-05-08', null, [1]]
		]);
		// After midnight the headings follow, the keys stay.
		expect(headings(entries, new Date(2026, 4, 11, 0, 0)).map((day) => day[1])).toEqual([
			'yesterday',
			null,
			null
		]);
	});

	// 25 hours lie between the two midnights of 25 October, 23 between those of 29 March.
	it.each([
		['autumn', new Date(2026, 9, 25, 23, 30), new Date(2026, 9, 24, 0, 30)],
		['spring', new Date(2026, 2, 30, 0, 30), new Date(2026, 2, 29, 0, 30)]
	])('finds yesterday when the clocks change in %s', (_, now, before) => {
		expect(byDay([entry(1, before)], now)[0].named).toBe('yesterday');
	});
});

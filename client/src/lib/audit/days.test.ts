import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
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

beforeEach(() => {
	vi.stubEnv('TZ', 'Europe/Paris');
});
afterEach(() => vi.unstubAllEnvs());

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

	it('gathers a day that comes back, and keeps the order of the list', () => {
		const late = new Date(2026, 4, 9, 23, 59);
		const early = new Date(2026, 4, 10, 0, 1);
		const entries = [entry(4, early), entry(3, late), entry(2, early), entry(1, late)];
		expect(headings(entries, new Date(2026, 4, 10, 12))).toEqual([
			['2026-05-10', 'today', [4, 2]],
			['2026-05-09', 'yesterday', [3, 1]]
		]);
	});

	// 25 hours lie between the two midnights of 25 October, 23 between those of 29 March.
	// Made in the test: the table is built before the time zone is set.
	it.each([
		['autumn', () => [new Date(2026, 9, 25, 23, 30), new Date(2026, 9, 24, 0, 30)]],
		['spring', () => [new Date(2026, 2, 30, 0, 30), new Date(2026, 2, 29, 0, 30)]]
	])('finds yesterday when the clocks change in %s', (_, dates) => {
		const [now, before] = dates();
		expect(byDay([entry(1, before)], now)[0].named).toBe('yesterday');
	});
});

import { afterEach, describe, expect, it, vi } from 'vitest';
import {
	cleared,
	filtersSet,
	isNarrowed,
	parseAudit,
	RESOURCES,
	START,
	toQuery,
	toSearch,
	WHO
} from './address';

const parse = (search: string) => parseAudit(new URLSearchParams(search));

describe('the address of the log', () => {
	afterEach(() => vi.unstubAllEnvs());

	it('opens on what the user did, and says nothing of it', () => {
		expect(parse('')).toEqual(START);
		expect(START.who).toBe('you');
		expect(toSearch(START)).toBe('');
		expect(toQuery(START)).toEqual({ limit: 50, actor: 'device' });
	});

	it.each([
		['claude', 'claude'],
		['mailboxes', 'mailbox'],
		['server', 'system'],
		['all', undefined]
	])('asks for the actor of %s', (who, actor) => {
		const filters = parse(`who=${who}`);
		expect(toSearch(filters)).toBe(`?who=${who}`);
		expect(toQuery(filters).actor).toBe(actor);
	});

	it('offers no choice for the rules', () => {
		expect(WHO).toEqual(['you', 'claude', 'mailboxes', 'server', 'all']);
		expect(parse('who=rule').who).toBe('you');
	});

	it('keeps every filter both ways', () => {
		const search = '?who=all&q=Work&resource=tag&account=2&from=2026-03-01&to=2026-03-02';
		expect(toSearch(parse(search))).toBe(search);
		expect(toQuery(parse(search))).toMatchObject({
			q: 'Work',
			resource: 'tag',
			account_id: 2
		});
	});

	it('takes every resource of the contract', () => {
		for (const resource of RESOURCES) {
			expect(parse(`resource=${resource}`).resource).toBe(resource);
		}
		expect(RESOURCES).toHaveLength(8);
	});

	it.each([
		'who=nobody',
		'resource=rule',
		'resource=constructor',
		'account=0',
		'account=-1',
		'account=two',
		'from=2026-02-31',
		'to=yesterday',
		'q=%20%20',
		`q=${'a'.repeat(201)}`
	])('ignores %s', (search) => {
		expect(parse(search)).toEqual(START);
	});

	it('takes a search of 200 characters, counted as the server does', () => {
		const q = '😀'.repeat(200);
		expect(parse(`q=${q}`).q).toBe(q);
	});

	it('puts reversed days in order', () => {
		expect(parse('from=2026-03-02&to=2026-03-01')).toMatchObject({
			from: '2026-03-01',
			to: '2026-03-02'
		});
	});

	it('includes both days, to the millisecond, across a change of clocks', () => {
		vi.stubEnv('TZ', 'Europe/Paris');
		expect(new Date(2026, 6, 1).getTimezoneOffset()).toBe(-120);
		// 29 March 2026 has 23 hours in Paris.
		const query = toQuery(parse('from=2026-03-29&to=2026-03-29'));
		expect(query.since).toBe('2026-03-28T23:00:00.000Z');
		expect(query.until).toBe('2026-03-29T21:59:59.999Z');
	});

	it('counts the filters of the panel, and clears all but who', () => {
		const filters = parse('who=claude&q=x&resource=tag&account=1&from=2026-03-01');
		expect(filtersSet(filters)).toBe(3);
		expect(isNarrowed(filters)).toBe(true);
		expect(isNarrowed(parse('q=x'))).toBe(true);
		expect(isNarrowed(parse('who=all'))).toBe(false);
		expect(cleared(filters)).toEqual({ ...START, who: 'claude' });
	});
});

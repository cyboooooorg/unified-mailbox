import { describe, expect, it } from 'vitest';
import { toQuery, toSearch } from '../inbox/filters';
import { lastDays, numbers } from './numbers';

describe('the address of each number', () => {
	const day = '2026-12-24';

	it.each([
		['the week', numbers.received(null), '?in=everywhere&date=7d'],
		['one day', numbers.received(day), `?in=everywhere&from=${day}&to=${day}`],
		['a tag', numbers.receivedAs(null, 'work'), '?in=everywhere&tag=work&date=7d'],
		['no tag', numbers.receivedAs(null, null), '?in=everywhere&untagged=1&date=7d'],
		[
			'a tag, one day',
			numbers.receivedAs(day, 'work'),
			`?in=everywhere&tag=work&from=${day}&to=${day}`
		],
		['unread', numbers.unread(3), '?is=unread&account=3'],
		['sorted without you', numbers.sorted, '?in=everywhere&is=tagged&date=30d'],
		['spam', numbers.spam, '?in=inbox&in=junk&tag=spam&date=7d'],
		['phishing', numbers.phishing, '?in=inbox&in=junk&is=phishing&date=7d'],
		[
			'a sender',
			numbers.from('news@example.com'),
			'?in=everywhere&sender=news%40example.com&date=30d'
		]
	])('%s', (_, of, search) => {
		expect(toSearch(of)).toBe(search);
	});
});

describe('the seven days', () => {
	it('end today, over a month and a year', () => {
		expect(lastDays(new Date(2027, 0, 2, 0, 5))).toEqual([
			'2026-12-27',
			'2026-12-28',
			'2026-12-29',
			'2026-12-30',
			'2026-12-31',
			'2027-01-01',
			'2027-01-02'
		]);
	});

	// The clocks change on 29 March and 25 October 2026 in Paris, the zone of these tests or not.
	it.each([
		['spring', new Date(2026, 2, 31, 23, 30)],
		['autumn', new Date(2026, 9, 27, 0, 30)]
	])('follow each other without a gap in %s, and make the week', (_, now) => {
		const asked = lastDays(now).map((day) => toQuery(numbers.received(day), now));
		for (let at = 1; at < asked.length; at++) expect(asked[at].since).toBe(asked[at - 1].until);
		expect(asked[0].since).toBe(toQuery(numbers.received(null), now).since);
		expect(new Date(asked[6].until!) > now).toBe(true);
	});
});

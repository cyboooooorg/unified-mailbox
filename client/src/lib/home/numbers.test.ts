import { describe, expect, it } from 'vitest';
import { toSearch } from '../inbox/filters';
import { homeFilters } from './numbers';

const DEFAULTS = [
	'important',
	'personal',
	'work',
	'transaction',
	'notification',
	'newsletter',
	'promotion',
	'spam'
];

describe('the address of each number', () => {
	const filters = homeFilters([...DEFAULTS, 'garden']);

	it.each([
		['need your attention', filters.attention!, '?is=unread&tag=important'],
		// A tag the user made is to be read.
		['to read', filters.toRead!, '?is=unread&tag=personal&tag=work&tag=transaction&tag=garden'],
		['sorted without you', filters.sorted, '?in=everywhere&is=tagged&date=2d'],
		['sorted, one tag', filters.sortedAs('work'), '?in=everywhere&tag=work&date=2d'],
		['spam set aside', filters.spam, '?in=inbox&in=junk&tag=spam&date=2d'],
		['look like phishing', filters.phishing, '?is=unread&is=phishing'],
		['could not be sorted', filters.failed, '?is=unread&is=sort_failed'],
		['to reply', filters.toReply, '?is=to_reply'],
		['wait for a reply', filters.unanswered, '?in=everywhere&is=waiting']
	])('%s', (_, of, search) => {
		expect(toSearch(of)).toBe(search);
	});
});

it('has no attention number without the tag Important', () => {
	expect(homeFilters(['work']).attention).toBeNull();
});

it('has no number to read when no tag is to be read', () => {
	expect(homeFilters(['important', 'newsletter', 'spam']).toRead).toBeNull();
});

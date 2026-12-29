import { beforeEach, describe, expect, it } from 'vitest';
import { locale } from '../i18n/locale.svelte';
import {
	confirmedText,
	confirmEndText,
	confirmUndoText,
	mayConfirm,
	mayCorrect,
	phishingText,
	taggedText
} from './corrections';

beforeEach(() => locale.set('en'));

const junk = { location: 'junk', sent: false, gone: false, spam_confirmed: false } as const;

it('leaves alone a mail that was sent, or is missing', () => {
	expect(mayCorrect({ sent: false, gone: false })).toBe(true);
	expect(mayCorrect({ sent: true, gone: false })).toBe(false);
	expect(mayCorrect({ sent: false, gone: true })).toBe(false);
});

it.each([
	[{}, true],
	[{ location: 'inbox' as const }, false],
	[{ spam_confirmed: true }, false],
	[{ sent: true }, false],
	[{ gone: true }, false]
])('confirms a spam of the junk only: %o', (over, may) => {
	expect(mayConfirm({ ...junk, ...over })).toBe(may);
});

describe('what a correction says', () => {
	it.each([
		['inbox', 'work', 'Work', 'Tag: Work.'],
		['junk', 'work', 'Work', 'Tag: Work. The mail stays in the junk.'],
		['junk', 'spam', 'Spam', 'Tag: Spam.'],
		['inbox', 'spam', 'Spam', 'Tag: Spam. The mail was not moved.']
	] as const)('in %s, tagged %s', (location, tag, name, text) => {
		expect(taggedText({ location }, tag, name)).toBe(text);
	});

	it.each([
		['inbox', true, 'Marked as phishing.'],
		['junk', true, 'Marked as phishing.'],
		['inbox', false, 'No longer marked as phishing.'],
		['junk', false, 'No longer marked as phishing. The mail stays in the junk.']
	] as const)('in %s, phishing: %s', (location, phishing, text) => {
		expect(phishingText({ location }, phishing)).toBe(text);
	});

	it('of spam, for one and for several', () => {
		expect(confirmedText(1)).toBe('Spam confirmed. It stays in the junk.');
		expect(confirmedText(1200)).toBe('1,200 spam mails confirmed. They stay in the junk.');
	});

	it.each([
		[2, [1, 2], 0, null],
		[1, [], 1, '1 mail could not be confirmed as spam.'],
		[2, [], 2, '2 mails could not be confirmed as spam.'],
		[2, [], 0, 'Nothing to confirm: already done, or no longer in the junk.'],
		[2, [1], 0, 'Spam confirmed. It stays in the junk.'],
		[
			3,
			[1, 2],
			1,
			'2 spam mails confirmed. They stay in the junk. 1 mail could not be confirmed as spam.'
		]
	])('once answered, of %i: %o changed, %i failed', (asked, changed, failed, text) => {
		expect(confirmEndText(asked, { changed, failed, lost: [] })).toBe(text);
	});

	it.each([
		[0, 'Action undone.'],
		[1, 'The confirmation could not be taken back.'],
		[2, 'The confirmation of 2 mails could not be taken back.']
	])('once taken back, %i failed', (failed, text) => {
		expect(confirmUndoText({ changed: [], failed, lost: [] })).toBe(text);
	});
});

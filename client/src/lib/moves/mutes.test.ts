import { beforeEach, expect, it } from 'vitest';
import { locale } from '../i18n/locale.svelte';
import { mutedText, muteEndText, muteUndoText } from './mutes';

beforeEach(() => locale.set('en'));

it.each([
	[0, 'Conversation muted. Its next mails will be archived.'],
	[1, 'Conversation muted. 1 mail archived.'],
	[3, 'Conversation muted. 3 mails archived.']
])('says what muting did with %i mails', (count, text) => {
	expect(mutedText(count)).toBe(text);
});

it.each([
	[{ failed: 0, unsure: false }, null],
	[{ failed: 1, unsure: false }, '1 mail could not be archived. The conversation is still muted.'],
	[{ failed: 2, unsure: false }, '2 mails could not be archived. The conversation is still muted.'],
	[{ failed: 0, unsure: true }, 'Some mails may not have been moved.']
])('says how the archiving ended: %o', (end, text) => {
	expect(muteEndText(end)).toBe(text);
});

it.each([
	[true, { failed: 0, unsure: false }, 'Action undone.'],
	[true, { failed: 2, unsure: false }, '2 mails could not be put back.'],
	[false, { failed: 0, unsure: false }, 'The conversation could not be unmuted.'],
	[
		false,
		{ failed: 1, unsure: false },
		'The conversation could not be unmuted. 1 mail could not be put back.'
	],
	[
		false,
		{ failed: 0, unsure: true },
		'The conversation could not be unmuted. Some mails may not have been put back.'
	]
])('says which part of an undo failed: unmuted %s, %o', (unmuted, back, text) => {
	expect(muteUndoText(unmuted, back)).toBe(text);
});

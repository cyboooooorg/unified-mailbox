import { beforeEach, describe, expect, it } from 'vitest';
import { locale } from '../i18n/locale.svelte';
import {
	leavesOut,
	leftOutChanges,
	leftOutEndText,
	leftOutText,
	leftOutUndoText,
	type Countable
} from './left-out';

beforeEach(() => locale.set('en'));

const mail = (id: number, left_out: boolean, location: Countable['location'] = 'inbox') => ({
	id,
	left_out,
	location
});
const [counted, out, sent] = [mail(1, false), mail(2, true), mail(3, false, 'sent')];

it.each([
	['a counted mail', [counted], true, [1]],
	['a mail left out', [out], false, [2]],
	['both', [counted, out], true, [1]],
	['a mail left out and a sent one', [out, sent], false, [2]],
	['a sent mail', [sent], true, []],
	['no mail', [], true, []]
])('leaves out as soon as one mail is counted: %s', (_, mails, leaves, changed) => {
	expect(leavesOut(mails)).toBe(leaves);
	expect(leftOutChanges(mails, leaves).map(({ id }) => id)).toEqual(changed);
});

describe('what it says', () => {
	it.each([
		[1, true, 'Left out of the statistics.'],
		[1200, true, '1,200 mails left out of the statistics.'],
		[1, false, 'Counted in the statistics again.'],
		[1200, false, '1,200 mails counted in the statistics again.']
	])('of %i, left out: %s', (count, leftOut, text) => {
		expect(leftOutText(count, leftOut)).toBe(text);
	});

	it.each([
		[2, true, [1, 2], 0, null],
		[2, true, [], 0, 'Nothing to change: already done.'],
		[1, true, [], 1, 'The statistics could not be changed for 1 mail.'],
		[2, false, [], 2, 'The statistics could not be changed for 2 mails.'],
		[2, true, [1], 0, 'Left out of the statistics.'],
		[
			3,
			false,
			[1, 2],
			1,
			'2 mails counted in the statistics again. The statistics could not be changed for 1 mail.'
		]
	])(
		'once answered, of %i, left out: %s: %o changed, %i failed',
		(asked, leftOut, changed, failed, text) => {
			expect(leftOutEndText(asked, leftOut, { changed, failed, lost: [] })).toBe(text);
		}
	);

	it.each([
		[0, 'Action undone.'],
		[2, 'The statistics could not be changed for 2 mails.']
	])('once taken back, %i failed', (failed, text) => {
		expect(leftOutUndoText({ changed: [], failed, lost: [] })).toBe(text);
	});
});

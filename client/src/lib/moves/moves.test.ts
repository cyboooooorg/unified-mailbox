import { beforeEach, describe, expect, it } from 'vitest';
import { locale } from '../i18n/locale.svelte';
import {
	applies,
	endText,
	movedText,
	samePlace,
	undoText,
	type Movable,
	type MoveTarget
} from './moves';

const mail = (over: Partial<Movable>): Movable => ({
	id: 1,
	location: 'inbox',
	folder_path: null,
	sent: false,
	gone: false,
	...over
});
const TARGETS: MoveTarget[] = ['archive', 'inbox', 'junk', 'trash'];

beforeEach(() => locale.set('en'));

describe('applies', () => {
	it.each([
		['inbox', ['archive', 'junk', 'trash']],
		['archive', ['inbox', 'junk', 'trash']],
		['folder', TARGETS],
		['junk', ['archive', 'inbox', 'trash']],
		['trash', ['inbox']],
		['sent', []]
	] as const)('from %s: %o', (location, targets) => {
		expect(TARGETS.filter((to) => applies(to, mail({ location })))).toEqual(targets);
	});

	it('moves neither a mail the user sent nor one that is missing', () => {
		for (const over of [{ sent: true }, { gone: true }]) {
			expect(TARGETS.filter((to) => applies(to, mail(over)))).toEqual([]);
		}
	});
});

describe('what is said', () => {
	it('of each move', () => {
		expect(TARGETS.map((to) => movedText(to, 1))).toEqual([
			'Mail archived.',
			'Mail moved to the inbox.',
			'Mail moved to junk.',
			'Mail moved to the trash.'
		]);
		expect(TARGETS.map((to) => movedText(to, 1200))).toEqual([
			'1,200 mails archived.',
			'1,200 mails moved to the inbox.',
			'1,200 mails moved to junk.',
			'1,200 mails moved to the trash.'
		]);
	});

	it.each([
		[3, { failed: 0, unsure: false }, null],
		[3, { failed: 2, unsure: false }, 'Mail archived. 2 mails could not be moved.'],
		[3, { failed: 1, unsure: false }, '2 mails archived. 1 mail could not be moved.'],
		[3, { failed: 3, unsure: false }, '3 mails could not be moved.'],
		[3, { failed: 0, unsure: true }, 'Some mails may not have been moved.']
	])('once a move of %i ended with %o', (count, end, text) => {
		expect(endText('archive', count, end)).toBe(text);
	});

	it.each([
		[{ failed: 0, unsure: false }, 'Action undone.'],
		[{ failed: 1, unsure: false }, '1 mail could not be put back.'],
		[{ failed: 2, unsure: false }, '2 mails could not be put back.'],
		[{ failed: 0, unsure: true }, 'Some mails may not have been put back.']
	])('once an undo ended with %o', (end, text) => {
		expect(undoText(end)).toBe(text);
	});
});

it('tells two folders apart', () => {
	const place = (folder_path: string) => ({ location: 'folder' as const, folder_path });
	expect(samePlace(place('Clients'), place('Clients'))).toBe(true);
	expect(samePlace(place('Clients'), place('Invoices'))).toBe(false);
});

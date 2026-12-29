import { beforeEach, describe, expect, it } from 'vitest';
import { locale } from '../i18n/locale.svelte';
import { lockChanges, lockedText, lockEndText, makesLocked, type Lockable } from './locks';

const mail = (id: number, locked: boolean, gone = false): Lockable => ({ id, locked, gone });

beforeEach(() => locale.set('en'));

describe('makesLocked', () => {
	it.each([
		['nothing', [], true],
		['one not locked', [mail(1, true), mail(2, false)], true],
		['all locked', [mail(1, true), mail(2, true)], false],
		[
			'a missing mail that is not locked, beside a locked one',
			[mail(1, true), mail(2, false, true)],
			false
		],
		['only a missing mail, locked', [mail(1, true, true)], false]
	])('%s', (_, mails, locks) => {
		expect(makesLocked(mails)).toBe(locks);
	});
});

it('changes neither a mail already in that state nor a missing one', () => {
	const mails = [mail(1, true), mail(2, false), mail(3, false, true), mail(4, true, true)];
	expect(lockChanges(mails, true).map(({ id }) => id)).toEqual([2]);
	expect(lockChanges(mails, false).map(({ id }) => id)).toEqual([1]);
});

describe('what is said', () => {
	it('of the action', () => {
		expect([lockedText(true, 1), lockedText(false, 1)]).toEqual([
			'Mail locked. Automatic sorting will not move it.',
			'Mail unlocked. Automatic sorting can move it.'
		]);
		expect([lockedText(true, 1200), lockedText(false, 2)]).toEqual([
			'1,200 mails locked. Automatic sorting will not move them.',
			'2 mails unlocked. Automatic sorting can move them.'
		]);
	});

	it.each([
		[{}, null],
		[{ waiting: 2 }, 'Not in your mailbox yet: the server will try again.'],
		[{ waiting: 1, unsupported: 1 }, 'Your mailbox cannot store it: it stays in the app.'],
		[{ waiting: 1, failed: 1 }, 'The lock could not be changed: the mail is as it was.'],
		[{ failed: 1200 }, '1,200 mails could not be locked or unlocked.']
	])('of its end: %o', (end, text) => {
		expect(lockEndText(true, { failed: 0, waiting: 0, unsupported: 0, ...end })).toBe(text);
	});

	it('of a mailbox that keeps a lock taken off here', () => {
		expect(lockEndText(false, { failed: 0, waiting: 0, unsupported: 1 })).toBe(
			'Your mailbox cannot remove its lock: only the app is unlocked.'
		);
	});
});

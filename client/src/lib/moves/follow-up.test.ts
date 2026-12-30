import { beforeEach, describe, expect, it, vi } from 'vitest';
import { locale } from '../i18n/locale.svelte';
import {
	followUpOf,
	settleable,
	settledText,
	settleEndText,
	settleLabel,
	settleUndoText,
	type Followed
} from './follow-up';

const mocks = vi.hoisted(() => ({ post: vi.fn() }));
vi.mock('../api/app', () => ({ api: { POST: mocks.post } }));

beforeEach(() => locale.set('en'));

const mail = (over: Partial<Followed> = {}): Followed => ({
	id: 1,
	to_reply: false,
	waiting: false,
	location: 'inbox',
	muted: false,
	tag: 'work',
	is_phishing: false,
	...over
});
const reply = mail({ to_reply: true });
const waiting = mail({ id: 2, waiting: true, location: 'sent', tag: null });

describe('the state of a mail', () => {
	it.each([
		['none', mail(), null],
		['to reply', reply, 'to_reply'],
		['waiting', waiting, 'waiting'],
		['moved out of the inbox', { ...reply, location: 'archive' as const }, null],
		['flagged as phishing', { ...reply, is_phishing: true }, null],
		['tagged as spam', { ...reply, tag: 'spam' }, null],
		['to reply, muted', { ...reply, muted: true }, null],
		['waiting, muted', { ...waiting, muted: true }, null],
		['waiting, in the trash', { ...waiting, location: 'trash' as const }, null]
	])('%s', (_, one, state) => {
		expect(followUpOf(one)).toBe(state);
		expect(settleable([one])).toHaveLength(state ? 1 : 0);
	});
});

describe('what it says', () => {
	it('of a mail to reply, of one that waits, and of both', () => {
		expect(settleLabel([mail(), reply])).toBe('Handled');
		expect(settleLabel([mail(), waiting])).toBe('Stop waiting');
		expect(settleLabel([reply, waiting])).toBe('Handled');
	});

	it.each([
		[1, false, 'Mail marked as handled.'],
		[1200, false, '1,200 mails marked as handled.'],
		[1, true, 'No longer waiting for a reply.'],
		[1200, true, 'No longer waiting for a reply to 1,200 mails.']
	])('of %i, waiting: %s', (count, waited, text) => {
		expect(settledText(count, waited)).toBe(text);
	});

	it.each([
		[2, [1, 2], 0, null],
		[2, [], 0, 'Nothing to change: already done.'],
		[1, [], 1, 'The follow-up could not be changed for 1 mail.'],
		[2, [1], 0, 'Mail marked as handled.'],
		[3, [1], 2, 'Mail marked as handled. The follow-up could not be changed for 2 mails.']
	])('once answered, of %i: %o changed, %i failed', (asked, changed, failed, text) => {
		expect(settleEndText(asked, false, { changed, failed, lost: [] })).toBe(text);
	});

	it('once taken back', () => {
		const end = { changed: [], lost: [] };
		expect(settleUndoText({ ...end, failed: 0 })).toBe('Action undone.');
		expect(settleUndoText({ ...end, failed: 2 })).toBe(
			'The follow-up could not be changed for 2 mails.'
		);
	});
});

describe('the request', () => {
	it('names 1,000 mails at most, and gives all those that changed', async () => {
		const { settle } = await import('./jobs');
		mocks.post.mockImplementation((_: string, { body }: { body: { ids: number[] } }) =>
			Promise.resolve({ data: { changed: body.ids } })
		);
		const ids = Array.from({ length: 1001 }, (_, at) => at + 1);
		expect(await settle(ids, false)).toEqual(ids);
		expect(mocks.post).toHaveBeenCalledTimes(2);
		expect(mocks.post).toHaveBeenLastCalledWith('/api/v1/mails/settle', {
			body: { ids: [1001], settled: false }
		});
		mocks.post.mockResolvedValueOnce({ data: { changed: [1] } });
		mocks.post.mockResolvedValue({ data: undefined });
		expect(await settle(ids, false)).toBeNull();
		expect(await settle([1], true)).toBeNull();
	});
});

import { beforeEach, expect, it, vi } from 'vitest';
import {
	createConversation,
	type Conversation,
	type ConversationDeps
} from './conversation.svelte';

type Answer = Awaited<ReturnType<ConversationDeps['fetch']>>;

/** A conversation of these mails. */
const of = (...ids: number[]) =>
	({ mails: ids.map((id) => ({ id })), total: ids.length }) as unknown as Conversation;

const fetch = vi.fn<ConversationDeps['fetch']>();
/** What settles each request, in order. */
let settle: ((answer: Answer) => Promise<void>)[];
const make = () => createConversation({ fetch });
const ids = (one: ReturnType<typeof make>) => one.mails.map((mail) => mail.id);

beforeEach(() => {
	settle = [];
	fetch.mockReset().mockImplementation(
		() =>
			new Promise((resolve) =>
				settle.push(async (answer) => {
					resolve(answer);
					await new Promise((done) => setTimeout(done));
				})
			)
	);
});

it('asks once for each mail, and for nothing without one', async () => {
	const one = make();
	one.follow(null);
	one.reload();
	expect(fetch).not.toHaveBeenCalled();
	one.follow(1);
	one.follow(1);
	expect(fetch.mock.calls).toEqual([[1]]);
	await settle[0](of(3, 1));
	expect(ids(one)).toEqual([3, 1]);
	expect(one.total).toBe(2);
});

it('shows nothing for a mail alone, or one that no longer exists', async () => {
	const one = make();
	one.follow(1);
	await settle[0](of(1));
	expect([ids(one), one.total]).toEqual([[], 0]);
	one.reload();
	await settle[1](of(3, 1));
	one.reload();
	await settle[2]('missing');
	expect([ids(one), one.total, one.failed]).toEqual([[], 0, false]);
});

it('drops the answer about the mail open before', async () => {
	const one = make();
	one.follow(1);
	one.follow(2);
	await settle[1](of(2, 5));
	await settle[0](of(1, 7));
	expect(ids(one)).toEqual([2, 5]);
	one.follow(3);
	expect(ids(one)).toEqual([]);
	await settle[2](null);
	expect(one.failed).toBe(true);
	one.follow(4);
	expect(one.failed).toBe(false);
});

it('keeps the latest of two answers, and what is shown when a reload fails', async () => {
	const one = make();
	one.follow(1);
	one.reload();
	await settle[1](of(1, 2, 3));
	await settle[0](of(1, 2));
	expect(ids(one)).toEqual([1, 2, 3]);
	one.reload();
	await settle[2](null);
	expect([ids(one), one.failed]).toEqual([[1, 2, 3], false]);
});

it('waits for the last request before it says that it failed', async () => {
	const one = make();
	one.follow(1);
	one.reload();
	await settle[0](null);
	expect(one.failed).toBe(false);
	await settle[1](null);
	expect(one.failed).toBe(true);
});

it('is still trying again when an older request answers', async () => {
	const one = make();
	one.follow(1);
	await settle[0](null);
	void one.retry();
	one.reload();
	await settle[1](null);
	expect([one.failed, one.retrying]).toEqual([true, true]);
	await settle[2](null);
	expect([one.failed, one.retrying]).toEqual([true, false]);
});

it('tries again once at a time, and keeps the failure until the answer', async () => {
	const one = make();
	void one.retry();
	expect(fetch).not.toHaveBeenCalled();
	one.follow(1);
	await settle[0](null);
	void one.retry();
	void one.retry();
	expect(fetch).toHaveBeenCalledTimes(2);
	expect([one.failed, one.retrying]).toEqual([true, true]);
	await settle[1](of(1, 2));
	expect([one.failed, one.retrying]).toEqual([false, false]);
	fetch.mockRejectedValue(new Error('invented'));
	one.follow(2);
	await vi.waitFor(() => expect(one.failed).toBe(true));
});

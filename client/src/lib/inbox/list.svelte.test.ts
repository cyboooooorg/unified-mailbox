import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { MailQuery } from './filters';
import { CHANGES_MS, createMailList, MARK_MAX, type Mail } from './list.svelte';

const mail = (id: number, over: Partial<Mail> = {}): Mail => ({
	id,
	account_id: 1,
	received_at: '2026-12-08T09:00:00Z',
	sender: 'shop@example.com',
	sender_name: 'Shop',
	recipients: [],
	subject: `Mail ${id}`,
	location: 'inbox',
	folder_path: null,
	sent: false,
	tag: 'work',
	sorted: true,
	is_phishing: false,
	is_read: false,
	locked: false,
	muted: false,
	gone: false,
	spam_confirmed: false,
	left_out: false,
	to_reply: false,
	waiting: false,
	summary: null,
	preview: '',
	...over
});
const page = (ids: number[], next: string | null = null, total = ids.length) => ({
	items: ids.map((id) => mail(id)),
	total,
	next_before: next
});

/** Conversations, each by the ids of its mails: the higher the id, the newer the mail. */
const dated = (id: number, over: Partial<Mail> = {}) =>
	mail(id, { received_at: `2026-12-08T09:${String(id).padStart(2, '0')}:00Z`, ...over });
const threads = (
	groups: (number | Mail)[][],
	next: string | null = null,
	total = groups.length,
	count = 5
) => ({
	items: groups.map((group) => {
		const mails = group.map((one) => (typeof one === 'number' ? dated(one) : one));
		return {
			id: 100 + mails[mails.length - 1].id,
			mails,
			count,
			participants: ['Ann'],
			user_wrote: false
		};
	}),
	total,
	next_before: next
});

/** A promise settled by the test. */
function deferred<T>() {
	let resolve!: (value: T) => void;
	const promise = new Promise<T>((done) => (resolve = done));
	return { promise, resolve };
}

function setup() {
	const deps = {
		fetchPage: vi.fn(),
		markOne: vi.fn().mockResolvedValue(true),
		markMany: vi.fn().mockResolvedValue(0),
		lockOne: vi.fn().mockResolvedValue({ failed: 0, waiting: 0, unsupported: 0 }),
		lockMany: vi.fn().mockResolvedValue({ failed: 0, waiting: 0, unsupported: 0 }),
		mute: vi.fn().mockResolvedValue({ job: null, archiving: [] }),
		confirmSpam: vi.fn((ids: number[]): Promise<number[] | null> => Promise.resolve(ids)),
		leaveOut: vi.fn((ids: number[]): Promise<number[] | null> => Promise.resolve(ids)),
		settle: vi.fn((ids: number[]): Promise<number[] | null> => Promise.resolve(ids)),
		startMove: vi.fn().mockResolvedValue(20),
		startUndo: vi.fn().mockResolvedValue(21),
		moveEnd: vi.fn().mockResolvedValue({ failed: 0, skipped: 0 }),
		mayRefresh: vi.fn().mockReturnValue(true)
	};
	const list = createMailList(deps);
	return { deps, list, ids: () => list.items.map((one) => one.id) };
}

beforeEach(() => void vi.useFakeTimers());
afterEach(() => void vi.useRealTimers());

describe('loading', () => {
	it('drops the answer of filters that were left', async () => {
		const { deps, list, ids } = setup();
		const slow = deferred<ReturnType<typeof page>>();
		deps.fetchPage.mockReturnValueOnce(slow.promise).mockResolvedValueOnce(page([2]));
		const first = list.open(() => ({}));
		await list.open(() => ({ unread: true }));
		slow.resolve(page([1]));
		await first;
		expect(ids()).toEqual([2]);
		expect(list.loading).toBe(false);
	});

	it('never leaves the old mails under new filters, even when they fail', async () => {
		const { deps, list, ids } = setup();
		deps.fetchPage.mockResolvedValueOnce(page([1])).mockRejectedValueOnce(new TypeError());
		await list.open(() => ({}));
		await list.open(() => ({ unread: true }));
		expect(ids()).toEqual([]);
		expect([list.failed, list.loaded]).toEqual([true, false]);
	});

	it('keeps the mails on screen when a refresh fails', async () => {
		const { deps, list, ids } = setup();
		deps.fetchPage.mockResolvedValueOnce(page([1])).mockResolvedValueOnce(null);
		await list.open(() => ({}));
		await list.refresh();
		expect(ids()).toEqual([1]);
		expect([list.failed, list.loaded]).toEqual([true, true]);
	});

	it('continues the same list, without a mail twice', async () => {
		const { deps, list, ids } = setup();
		let day = 'one';
		deps.fetchPage
			.mockResolvedValueOnce(page([3, 2], 'after-2', 3))
			.mockResolvedValueOnce(page([2, 1], null, 3));
		await list.open(() => ({ since: day }));
		day = 'two';
		await list.more();
		expect(deps.fetchPage.mock.calls[1]).toEqual([{ since: 'one', before: 'after-2' }]);
		expect(ids()).toEqual([3, 2, 1]);
		expect(list.hasMore).toBe(false);
		await list.more();
		expect(deps.fetchPage).toHaveBeenCalledTimes(2);
	});

	it('asks once for the next page, and can ask again after a failure', async () => {
		const { deps, list, ids } = setup();
		deps.fetchPage
			.mockResolvedValueOnce(page([2], 'after-2', 2))
			.mockResolvedValueOnce(null)
			.mockResolvedValueOnce(page([1], null, 2));
		await list.open(() => ({}));
		await Promise.all([list.more(), list.more()]);
		expect(deps.fetchPage).toHaveBeenCalledTimes(2);
		expect([list.moreFailed, list.hasMore]).toEqual([true, true]);
		await list.more();
		expect(ids()).toEqual([2, 1]);
		expect(list.moreFailed).toBe(false);
	});

	it('asks for no next page while the first one is read again', async () => {
		const { deps, list } = setup();
		const slow = deferred<ReturnType<typeof page>>();
		deps.fetchPage.mockResolvedValueOnce(page([2], 'after-2', 2)).mockReturnValueOnce(slow.promise);
		await list.open(() => ({}));
		const refresh = list.refresh();
		await list.more();
		expect(deps.fetchPage).toHaveBeenCalledTimes(2);
		slow.resolve(page([2], 'after-2', 2));
		await refresh;
	});

	it('drops the next page of filters that were left', async () => {
		const { deps, list, ids } = setup();
		const slow = deferred<ReturnType<typeof page>>();
		deps.fetchPage
			.mockResolvedValueOnce(page([2], 'after-2', 2))
			.mockReturnValueOnce(slow.promise)
			.mockResolvedValueOnce(page([9]));
		await list.open(() => ({}));
		const more = list.more();
		await list.open(() => ({ unread: true }));
		slow.resolve(page([1]));
		await more;
		expect(ids()).toEqual([9]);
		expect(list.loadingMore).toBe(false);
	});
});

describe('staying fresh', () => {
	it('groups the changes, then refreshes by itself', async () => {
		const { deps, list, ids } = setup();
		deps.fetchPage.mockResolvedValueOnce(page([1])).mockResolvedValue(page([2, 1]));
		await list.open(() => ({}));
		list.changed();
		await vi.advanceTimersByTimeAsync(CHANGES_MS - 1);
		list.changed();
		expect(deps.fetchPage).toHaveBeenCalledTimes(1);
		await vi.advanceTimersByTimeAsync(1);
		expect(deps.fetchPage).toHaveBeenCalledTimes(2);
		expect(ids()).toEqual([2, 1]);
		await vi.advanceTimersByTimeAsync(CHANGES_MS * 3);
		expect(deps.fetchPage).toHaveBeenCalledTimes(2);
	});

	it('only says so while the user is in the list', async () => {
		const { deps, list, ids } = setup();
		deps.mayRefresh.mockReturnValue(false);
		deps.fetchPage.mockResolvedValueOnce(page([1])).mockResolvedValue(page([2, 1]));
		await list.open(() => ({}));
		list.changed();
		await vi.advanceTimersByTimeAsync(CHANGES_MS);
		expect(ids()).toEqual([1]);
		expect(list.outdated).toBe(true);
		await list.refresh();
		expect(ids()).toEqual([2, 1]);
		expect(list.outdated).toBe(false);
	});

	it('only says so once more than one page is loaded', async () => {
		const { deps, list } = setup();
		deps.fetchPage
			.mockResolvedValueOnce(page([3], 'after-3', 2))
			.mockResolvedValueOnce(page([2], null, 2))
			.mockResolvedValue(page([4], 'after-4', 3));
		await list.open(() => ({}));
		await list.more();
		list.changed();
		await vi.advanceTimersByTimeAsync(CHANGES_MS);
		expect(list.outdated).toBe(true);
	});

	it('says nothing when the change is not on screen', async () => {
		const { deps, list } = setup();
		deps.mayRefresh.mockReturnValue(false);
		deps.fetchPage.mockImplementation(() => Promise.resolve(page([2, 1])));
		await list.open(() => ({}));
		list.changed();
		await vi.advanceTimersByTimeAsync(CHANGES_MS);
		expect(deps.fetchPage).toHaveBeenCalledTimes(2);
		expect(list.outdated).toBe(false);
	});

	it('looks again after a change announced while it was loading', async () => {
		const { deps, list, ids } = setup();
		const slow = deferred<ReturnType<typeof page>>();
		deps.fetchPage.mockReturnValueOnce(slow.promise).mockResolvedValue(page([2, 1]));
		const first = list.open(() => ({}));
		list.changed();
		await vi.advanceTimersByTimeAsync(CHANGES_MS);
		slow.resolve(page([1]));
		await first;
		expect(ids()).toEqual([1]);
		await vi.advanceTimersByTimeAsync(CHANGES_MS);
		expect(ids()).toEqual([2, 1]);
	});

	it('loads by itself after a failure, when the stream comes back', async () => {
		const { deps, list, ids } = setup();
		deps.fetchPage.mockResolvedValueOnce(null).mockResolvedValue(page([1]));
		await list.open(() => ({}));
		list.changed();
		await vi.advanceTimersByTimeAsync(CHANGES_MS);
		expect(ids()).toEqual([1]);
	});

	it('believes the latest look, not the last to answer', async () => {
		const { deps, list } = setup();
		const slow = deferred<ReturnType<typeof page>>();
		deps.mayRefresh.mockReturnValue(false);
		deps.fetchPage
			.mockResolvedValueOnce(page([1]))
			.mockReturnValueOnce(slow.promise)
			.mockResolvedValueOnce(page([2, 1]));
		await list.open(() => ({}));
		list.changed();
		await vi.advanceTimersByTimeAsync(CHANGES_MS);
		list.changed();
		await vi.advanceTimersByTimeAsync(CHANGES_MS);
		slow.resolve(page([1]));
		await vi.advanceTimersByTimeAsync(0);
		expect(list.outdated).toBe(true);
	});

	it.each([
		[
			'a mail on screen that changed',
			{ ...page([2, 1]), items: [mail(2, { tag: 'spam' }), mail(1)] }
		],
		['a number of mails that changed', page([2, 1], 'after-1', 3)]
	])('sees %s', async (_, changed) => {
		const { deps, list } = setup();
		deps.mayRefresh.mockReturnValue(false);
		deps.fetchPage.mockResolvedValueOnce(page([2, 1])).mockResolvedValue(changed);
		await list.open(() => ({}));
		list.changed();
		await vi.advanceTimersByTimeAsync(CHANGES_MS);
		expect(list.outdated).toBe(true);
		// Said once: another change asks nothing more.
		list.changed();
		await vi.advanceTimersByTimeAsync(CHANGES_MS);
		expect(deps.fetchPage).toHaveBeenCalledTimes(2);
	});

	it('does not call new filters outdated for a look at the old ones', async () => {
		const { deps, list } = setup();
		const slow = deferred<ReturnType<typeof page>>();
		deps.mayRefresh.mockReturnValue(false);
		deps.fetchPage
			.mockResolvedValueOnce(page([1]))
			.mockReturnValueOnce(slow.promise)
			.mockResolvedValueOnce(page([9]));
		await list.open(() => ({}));
		list.changed();
		await vi.advanceTimersByTimeAsync(CHANGES_MS);
		await list.open(() => ({ unread: true }));
		slow.resolve(page([2, 1]));
		await vi.advanceTimersByTimeAsync(0);
		expect(list.outdated).toBe(false);
	});

	it('drops what is answered once the screen is left', async () => {
		const { deps, list, ids } = setup();
		const slow = deferred<ReturnType<typeof page>>();
		deps.fetchPage.mockReturnValueOnce(slow.promise);
		const loading = list.open(() => ({}));
		list.stop();
		slow.resolve(page([1]));
		await loading;
		expect(ids()).toEqual([]);
	});

	it('is silent once the screen is left', async () => {
		const { deps, list } = setup();
		deps.fetchPage.mockResolvedValue(page([1]));
		await list.open(() => ({}));
		list.changed();
		list.stop();
		await vi.advanceTimersByTimeAsync(CHANGES_MS);
		expect(deps.fetchPage).toHaveBeenCalledTimes(1);
	});
});

describe('marking', () => {
	const states = (list: ReturnType<typeof setup>['list']) => list.items.map((one) => one.is_read);

	it('shows at once, and stays whatever is loaded meanwhile', async () => {
		const { deps, list } = setup();
		const answer = deferred<boolean>();
		deps.fetchPage.mockImplementation(() => Promise.resolve(page([2, 1])));
		deps.markOne.mockReturnValueOnce(answer.promise);
		await list.open(() => ({}));
		const marking = list.mark([2], true);
		expect(states(list)).toEqual([true, false]);
		await list.refresh();
		expect(states(list)).toEqual([true, false]);
		answer.resolve(true);
		expect(await marking).toEqual({ failed: 0, unsure: false });
		expect(deps.markOne.mock.calls).toEqual([[2, true]]);
		expect(states(list)).toEqual([true, false]);
	});

	it('puts a mail back when its mailbox does not take it', async () => {
		const { deps, list } = setup();
		deps.fetchPage.mockResolvedValue(page([2, 1]));
		deps.markOne.mockRejectedValueOnce(new TypeError());
		await list.open(() => ({}));
		expect(await list.mark([2], true)).toEqual({ failed: 1, unsure: false });
		expect(states(list)).toEqual([false, false]);
	});

	it('leaves the last choice when an older one fails after it', async () => {
		const { deps, list } = setup();
		const older = deferred<boolean>();
		deps.fetchPage.mockResolvedValue({ ...page([1]), items: [mail(1, { is_read: true })] });
		deps.markOne.mockReturnValueOnce(older.promise).mockResolvedValueOnce(true);
		await list.open(() => ({}));
		const first = list.mark([1], true);
		await list.mark([1], false);
		older.resolve(false);
		await first;
		expect(states(list)).toEqual([false]);
	});

	it('takes a read mail out of the unread ones, once it is read', async () => {
		const { deps, list, ids } = setup();
		deps.fetchPage.mockResolvedValue(page([3, 2, 1], 'after-1', 10));
		await list.open(() => ({ unread: true }));
		await list.mark([2], true);
		expect(ids()).toEqual([3, 1]);
		expect(list.total).toBe(9);
	});

	it('sends a selection at once, in parts the server takes', async () => {
		const { deps, list } = setup();
		const all = Array.from({ length: MARK_MAX + 1 }, (_, at) => at + 1);
		deps.fetchPage.mockResolvedValue(page(all));
		await list.open(() => ({}));
		await list.mark(all, true);
		expect(deps.markMany.mock.calls.map(([ids]) => (ids as number[]).length)).toEqual([
			MARK_MAX,
			1
		]);
		expect(deps.markOne).not.toHaveBeenCalled();
	});

	it('reads the list again when some mails of a selection failed', async () => {
		const { deps, list } = setup();
		deps.fetchPage
			.mockResolvedValueOnce(page([2, 1]))
			.mockResolvedValueOnce({ ...page([2, 1]), items: [mail(2, { is_read: true }), mail(1)] });
		deps.markMany.mockResolvedValueOnce(1);
		await list.open(() => ({}));
		expect(await list.mark([2, 1], true)).toEqual({ failed: 1, unsure: false });
		expect(states(list)).toEqual([true, false]);
	});

	it('puts a whole selection back when the server did not take it', async () => {
		const { deps, list } = setup();
		deps.fetchPage.mockResolvedValue(page([2, 1]));
		deps.markMany.mockResolvedValueOnce(null);
		await list.open(() => ({}));
		expect(await list.mark([2, 1], true)).toEqual({ failed: 2, unsure: false });
		expect(states(list)).toEqual([false, false]);
	});

	it('goes back to what the server has when two choices fail', async () => {
		const { deps, list } = setup();
		const first = deferred<boolean>();
		const second = deferred<boolean>();
		deps.fetchPage.mockResolvedValue(page([1]));
		deps.markOne.mockReturnValueOnce(first.promise).mockReturnValueOnce(second.promise);
		await list.open(() => ({}));
		const both = [list.mark([1], true), list.mark([1], false)];
		first.resolve(false);
		second.resolve(false);
		await Promise.all(both);
		expect(states(list)).toEqual([false]);
		// The other way round, from a mail that is read.
		deps.fetchPage.mockResolvedValue({ ...page([1]), items: [mail(1, { is_read: true })] });
		await list.refresh();
		deps.markOne.mockResolvedValue(false);
		await Promise.all([list.mark([1], false), list.mark([1], true)]);
		expect(states(list)).toEqual([true]);
	});

	it('holds over a page that was asked for before it', async () => {
		const { deps, list } = setup();
		const slow = deferred<ReturnType<typeof page>>();
		deps.fetchPage.mockResolvedValueOnce(page([2, 1])).mockReturnValueOnce(slow.promise);
		await list.open(() => ({}));
		const refresh = list.refresh();
		await list.mark([2], true);
		slow.resolve(page([2, 1]));
		await refresh;
		expect(states(list)).toEqual([true, false]);
		// A page asked for after it is the truth again.
		deps.fetchPage.mockResolvedValueOnce(page([2, 1]));
		await list.refresh();
		expect(states(list)).toEqual([false, false]);
	});

	it('does not bring a read mail back among the unread ones', async () => {
		const { deps, list, ids } = setup();
		const slow = deferred<ReturnType<typeof page>>();
		deps.fetchPage.mockResolvedValueOnce(page([2, 1])).mockReturnValueOnce(slow.promise);
		await list.open(() => ({ unread: true }));
		const refresh = list.refresh();
		await list.mark([2], true);
		slow.resolve(page([2, 1]));
		await refresh;
		expect(ids()).toEqual([1]);
		expect(list.total).toBe(1);
	});

	it('does not move the list under the reader after a partial failure', async () => {
		const { deps, list } = setup();
		deps.mayRefresh.mockReturnValue(false);
		deps.fetchPage.mockResolvedValue(page([2, 1]));
		deps.markMany.mockResolvedValueOnce(1);
		await list.open(() => ({}));
		await list.mark([2, 1], true);
		expect(deps.fetchPage).toHaveBeenCalledTimes(1);
		expect(list.outdated).toBe(true);
		// Most of them changed: they stay as asked until the list is read again.
		expect(states(list)).toEqual([true, true]);
	});

	it('does not drop the pages loaded after a partial failure', async () => {
		const { deps, list, ids } = setup();
		deps.fetchPage
			.mockResolvedValueOnce(page([2], 'after-2', 2))
			.mockResolvedValueOnce(page([1], null, 2));
		deps.markMany.mockResolvedValueOnce(1);
		await list.open(() => ({}));
		await list.more();
		await list.mark([2, 1], true);
		expect(ids()).toEqual([2, 1]);
		expect(list.outdated).toBe(true);
	});

	it('keeps a mail marked unread among the unread ones', async () => {
		const { deps, list, ids } = setup();
		deps.fetchPage.mockResolvedValue(page([2, 1]));
		await list.open(() => ({ unread: true }));
		await list.mark([2], false);
		expect(ids()).toEqual([2, 1]);
		expect(list.total).toBe(2);
	});

	it('invents no number when the end of a job is not known', async () => {
		const { deps, list } = setup();
		deps.fetchPage.mockResolvedValue(page([2, 1]));
		deps.markMany.mockResolvedValueOnce('unknown');
		await list.open(() => ({}));
		expect(await list.mark([2, 1], true)).toEqual({ failed: 0, unsure: true });
		expect(deps.fetchPage).toHaveBeenCalledTimes(2);
	});

	it('puts back only the part the server did not take', async () => {
		const { deps, list } = setup();
		const all = Array.from({ length: MARK_MAX + 2 }, (_, at) => at + 1);
		deps.fetchPage.mockResolvedValue(page(all));
		deps.markMany.mockResolvedValueOnce(0).mockResolvedValueOnce(null);
		await list.open(() => ({}));
		expect(await list.mark(all, true)).toEqual({ failed: 2, unsure: false });
		expect(states(list).filter((read) => !read)).toHaveLength(2);
		expect(states(list).at(-1)).toBe(false);
	});

	it('sends no more parts once undone', async () => {
		const { deps, list } = setup();
		const all = Array.from({ length: MARK_MAX + 2 }, (_, at) => at + 1);
		const first = deferred<number>();
		deps.fetchPage.mockResolvedValue(page(all));
		deps.markMany.mockReturnValueOnce(first.promise);
		await list.open(() => ({}));
		const marking = list.mark(all, true);
		await list.mark(all, false);
		first.resolve(0);
		await marking;
		expect(deps.markMany.mock.calls.map(([, read]) => read as boolean)).toEqual([
			true,
			false,
			false
		]);
		expect(states(list).every((read) => read === false)).toBe(true);
	});
});

describe('the open mail', () => {
	const unread = () => ({ unread: true });

	it('stays in its place once read under the unread filter, until it is left', async () => {
		const { deps, list, ids } = setup();
		deps.fetchPage.mockResolvedValueOnce(page([3, 2, 1]));
		await list.open(unread);
		list.hold(2);
		await list.mark([2], true);
		expect(ids()).toEqual([3, 2, 1]);
		expect(list.items[1].is_read).toBe(true);
		// The count is the server's.
		expect(list.total).toBe(2);
		list.hold(null);
		expect(ids()).toEqual([3, 1]);
	});

	it('stays through a refresh that no longer lists it, among the others by date', async () => {
		const { deps, list, ids } = setup();
		const at = (id: number) => mail(id, { received_at: `2026-12-0${id}T09:00:00Z` });
		const listOf = (...some: number[]) => ({ ...page(some), items: some.map(at) });
		deps.fetchPage.mockResolvedValueOnce(listOf(3, 2, 1)).mockResolvedValue(listOf(5, 3, 1));
		await list.open(() => ({}));
		list.hold(2);
		await list.refresh();
		expect(ids()).toEqual([5, 3, 2, 1]);
		await list.refresh();
		expect(ids()).toEqual([5, 3, 2, 1]);
		list.hold(3);
		expect(ids()).toEqual([5, 3, 1]);
	});

	it('does not offer a refresh because of the mail it holds', async () => {
		const { deps, list } = setup();
		deps.fetchPage.mockResolvedValueOnce(page([2, 1])).mockResolvedValue(page([1]));
		await list.open(unread);
		list.hold(2);
		await list.mark([2], true);
		deps.mayRefresh.mockReturnValue(false);
		list.changed();
		await vi.advanceTimersByTimeAsync(CHANGES_MS);
		expect(list.outdated).toBe(false);
	});

	it('does not follow to other filters that do not list it', async () => {
		const { deps, list, ids } = setup();
		deps.fetchPage.mockResolvedValueOnce(page([2, 1])).mockResolvedValue(page([1]));
		await list.open(() => ({}));
		list.hold(2);
		await list.open(unread);
		expect(ids()).toEqual([1]);
	});

	it('keeps a mail that is held before it shows', async () => {
		const { deps, list, ids } = setup();
		list.hold(2);
		deps.fetchPage.mockResolvedValueOnce(page([2, 1])).mockResolvedValue(page([1]));
		await list.open(() => ({}));
		await list.refresh();
		expect(ids()).toEqual([2, 1]);
	});
});

describe('the choices made here', () => {
	it('tell what a request answered in the meantime cannot know', async () => {
		const { deps, list } = setup();
		const put = deferred<boolean>();
		deps.markOne.mockReturnValueOnce(put.promise);
		const since = list.stamp();
		expect(list.choice(7, since)).toEqual({});
		// A mail the list does not show counts too.
		const marked = list.mark([7], true);
		expect(list.choice(7, since)).toEqual({ is_read: true });
		expect(list.choice(7, list.stamp())).toEqual({ is_read: true });
		put.resolve(true);
		await marked;
		expect(list.choice(7, since)).toEqual({ is_read: true });
		// Asked after the mailbox took it: the server knows.
		expect(list.choice(7, list.stamp())).toEqual({});
	});

	it('forget what the mailbox refused', async () => {
		const { deps, list } = setup();
		deps.markOne.mockResolvedValueOnce(false);
		const since = list.stamp();
		await list.mark([7], true);
		expect(list.choice(7, since)).toEqual({});
	});
});

describe('locking', () => {
	const done = { failed: 0, waiting: 0, unsupported: 0 };
	const locks = (list: ReturnType<typeof setup>['list']) => list.items.map((one) => one.locked);

	it('shows at once, and says where the mailbox stands', async () => {
		const { deps, list } = setup();
		deps.fetchPage.mockResolvedValueOnce(page([2, 1]));
		await list.open(() => ({}));
		const put = deferred<typeof done>();
		deps.lockOne.mockReturnValueOnce(put.promise);
		const since = list.stamp();
		const locked = list.lock([2], true);
		expect(locks(list)).toEqual([true, false]);
		expect(list.choice(2, since)).toEqual({ locked: true });
		put.resolve({ ...done, waiting: 1 });
		expect(await locked).toEqual({ ...done, waiting: 1 });
		expect(locks(list)).toEqual([true, false]);
		expect(list.choice(2, since)).toEqual({ locked: true });
		expect(deps.lockOne).toHaveBeenCalledWith(2, true);
	});

	it.each([[[2]], [[2, 1]]])('puts back what the server refused: %o', async (ids) => {
		const { deps, list } = setup();
		deps.fetchPage.mockResolvedValueOnce(page([2, 1]));
		await list.open(() => ({}));
		deps.lockOne.mockResolvedValueOnce(null);
		deps.lockMany.mockRejectedValueOnce(new TypeError());
		expect(await list.lock(ids, true)).toEqual({ ...done, failed: ids.length });
		expect(locks(list)).toEqual([false, false]);
	});

	it('leaves the choice of read or unread alone, and the reverse', async () => {
		const { deps, list } = setup();
		deps.fetchPage.mockResolvedValueOnce(page([1]));
		await list.open(() => ({}));
		const put = deferred<boolean>();
		deps.markOne.mockReturnValueOnce(put.promise);
		const marked = list.mark([1], true);
		await list.lock([1], true);
		expect(list.items[0]).toMatchObject({ is_read: true, locked: true });
		put.resolve(false);
		await marked;
		expect(list.items[0]).toMatchObject({ is_read: false, locked: true });
	});

	it('takes an unlocked mail out of the locked ones, but the open one', async () => {
		const { deps, list, ids } = setup();
		const both = { ...page([2, 1]), items: [2, 1].map((id) => mail(id, { locked: true })) };
		deps.fetchPage.mockResolvedValueOnce(both);
		await list.open(() => ({ locked: true }));
		list.hold(2);
		expect(await list.lock([2, 1], false)).toEqual(done);
		expect(ids()).toEqual([2]);
		expect(locks(list)).toEqual([false]);
		expect(list.total).toBe(0);
		list.hold(null);
		expect(ids()).toEqual([]);
	});

	it('corrects a page asked for before the server took it', async () => {
		const { deps, list, ids } = setup();
		const late = deferred<ReturnType<typeof page>>();
		deps.fetchPage.mockReturnValueOnce(late.promise);
		const opened = list.open(() => ({ locked: true }));
		await list.lock([2], false);
		late.resolve({ ...page([2, 1]), items: [2, 1].map((id) => mail(id, { locked: true })) });
		await opened;
		expect(ids()).toEqual([1]);
		expect(list.total).toBe(1);
	});

	it('goes in several requests, adds up their answers and skips those undone', async () => {
		const { deps, list } = setup();
		deps.fetchPage.mockResolvedValue(page([1]));
		await list.open(() => ({}));
		const many = Array.from({ length: MARK_MAX + 1 }, (_, at) => at + 1);
		deps.lockMany.mockResolvedValue({ ...done, waiting: 1, unsupported: 1 });
		expect(await list.lock(many, true)).toEqual({ failed: 0, waiting: 2, unsupported: 2 });
		expect(deps.lockMany.mock.calls.map(([part]) => (part as number[]).length)).toEqual([
			MARK_MAX,
			1
		]);
		deps.lockMany.mockClear();
		const first = list.lock(many, false);
		await Promise.all([first, list.lock(many, true)]);
		expect(deps.lockMany.mock.calls.filter(([, locked]) => !locked)).toHaveLength(1);
		expect(locks(list)).toEqual([true]);
	});

	it('keeps the last of two opposite choices, whichever is answered first', async () => {
		const { deps, list, ids } = setup();
		deps.fetchPage.mockResolvedValue({ ...page([1]), items: [mail(1, { locked: true })] });
		await list.open(() => ({ locked: true }));
		const since = list.stamp();
		const [off, on] = [deferred<typeof done>(), deferred<typeof done>()];
		deps.lockOne.mockReturnValueOnce(off.promise).mockReturnValueOnce(on.promise);
		const first = list.lock([1], false);
		const second = list.lock([1], true);
		off.resolve(done);
		await first;
		expect(ids()).toEqual([1]);
		expect(locks(list)).toEqual([true]);
		expect(list.choice(1, since)).toEqual({ locked: true });
		on.resolve(done);
		await second;
		expect(locks(list)).toEqual([true]);
	});

	it('waits for the answer before it says that the list changed', async () => {
		const { deps, list } = setup();
		deps.mayRefresh.mockReturnValue(false);
		deps.fetchPage.mockResolvedValueOnce(page([2, 1]));
		await list.open(() => ({}));
		const put = deferred<typeof done>();
		deps.lockOne.mockReturnValueOnce(put.promise);
		const locked = list.lock([2], true);
		// The server holds the lock and announces it; the mailbox is slow.
		deps.fetchPage.mockResolvedValue({
			...page([2, 1]),
			items: [mail(2, { locked: true }), mail(1)]
		});
		list.changed();
		await vi.advanceTimersByTimeAsync(CHANGES_MS * 3);
		expect(list.outdated).toBe(false);
		put.resolve(done);
		await locked;
		expect(deps.fetchPage).toHaveBeenCalledTimes(1);
		await vi.advanceTimersByTimeAsync(CHANGES_MS);
		expect(deps.fetchPage).toHaveBeenCalledTimes(2);
		expect(list.outdated).toBe(false);
	});

	it('counts right after a page that came before the answer', async () => {
		const { deps, list, ids } = setup();
		deps.mayRefresh.mockReturnValue(false);
		const all = (of: number[], next: string | null, total: number) => ({
			items: of.map((id) => mail(id, { locked: true })),
			total,
			next_before: next
		});
		deps.fetchPage.mockResolvedValueOnce(all([4, 3], 'b', 4));
		await list.open(() => ({ locked: true }));
		const put = deferred<typeof done>();
		deps.lockOne.mockReturnValueOnce(put.promise);
		const unlocked = list.lock([4], false);
		// The server no longer counts it.
		deps.fetchPage.mockResolvedValueOnce(all([2, 1], null, 3));
		await list.more();
		list.changed();
		await vi.advanceTimersByTimeAsync(CHANGES_MS);
		deps.fetchPage.mockResolvedValue(all([3, 2], 'c', 3));
		put.resolve(done);
		await unlocked;
		await vi.advanceTimersByTimeAsync(CHANGES_MS);
		expect(ids()).toEqual([3, 2, 1]);
		expect(list.total).toBe(3);
		expect(list.outdated).toBe(false);
	});

	it('reads the list again when some of the mails failed', async () => {
		const { deps, list } = setup();
		deps.fetchPage.mockResolvedValue(page([2, 1]));
		await list.open(() => ({}));
		deps.lockMany.mockResolvedValueOnce({ ...done, failed: 1 });
		const since = list.stamp();
		expect((await list.lock([2, 1], true)).failed).toBe(1);
		// Which one failed is not known: nothing is taken for granted.
		expect(list.choice(1, since)).toEqual({});
		expect(deps.fetchPage).toHaveBeenCalledTimes(2);
	});
});

describe('muting', () => {
	const muted = (list: ReturnType<typeof setup>['list']) => list.items.map((one) => one.muted);

	it('shows at once on the mail, and on the others once the server has answered', async () => {
		const { deps, list } = setup();
		deps.fetchPage.mockResolvedValueOnce(page([3, 2, 1]));
		await list.open(() => ({}));
		const put = deferred<{ job: number; archiving: number[] }>();
		deps.mute.mockReturnValueOnce(put.promise);
		const since = list.stamp();
		const answered = list.mute(3, true);
		expect(muted(list)).toEqual([true, false, false]);
		expect(list.choice(3, since)).toEqual({ muted: true });
		put.resolve({ job: 20, archiving: [3, 1] });
		expect(await answered).toEqual({ job: 20, archiving: [3, 1] });
		expect(muted(list)).toEqual([true, false, true]);
		expect(list.choice(1, since)).toEqual({ muted: true });
		expect(deps.mute).toHaveBeenCalledExactlyOnceWith(3, true);
	});

	it('unmutes the others it is told of', async () => {
		const { deps, list } = setup();
		const all = [3, 2, 1].map((id) => mail(id, { muted: true }));
		deps.fetchPage.mockResolvedValueOnce({ ...page([3, 2, 1]), items: all });
		await list.open(() => ({}));
		await list.mute(3, false, [3, 1]);
		expect(muted(list)).toEqual([false, true, false]);
		expect(deps.mute).toHaveBeenCalledExactlyOnceWith(3, false);
	});

	it('puts back what the server refused, and says why', async () => {
		const { deps, list } = setup();
		deps.fetchPage.mockResolvedValueOnce(page([1]));
		await list.open(() => ({}));
		deps.mute.mockResolvedValueOnce('no_conversation');
		expect(await list.mute(1, true)).toBe('no_conversation');
		expect(muted(list)).toEqual([false]);
		deps.mute.mockRejectedValueOnce(new TypeError());
		expect(await list.mute(1, true)).toBeNull();
		expect(muted(list)).toEqual([false]);
	});

	it('takes an unmuted mail out of the muted ones, but the open one', async () => {
		const { deps, list, ids } = setup();
		const all = [3, 2, 1].map((id) => mail(id, { muted: true }));
		deps.fetchPage.mockResolvedValueOnce({ ...page([3, 2, 1]), items: all });
		await list.open(() => ({ muted: true }));
		list.hold(3);
		await list.mute(3, false, [2]);
		expect(ids()).toEqual([3, 1]);
		expect(muted(list)).toEqual([false, true]);
		expect(list.total).toBe(1);
		list.hold(null);
		expect(ids()).toEqual([1]);
	});

	it('follows the job the server started, whatever its size, and starts none', async () => {
		const { deps, list, ids } = setup();
		deps.fetchPage.mockResolvedValue(page([2, 1]));
		await list.open(() => ({ location: ['inbox'] }));
		const many = Array.from({ length: MARK_MAX + 1 }, (_, at) => mail(at + 2));
		const { ended } = list.move(many, 'archive', { job: 40, count: many.length });
		expect(ids()).toEqual([1]);
		expect(await ended).toEqual({ failed: 0, unsure: false });
		expect(deps.startMove).not.toHaveBeenCalled();
		expect(deps.moveEnd).toHaveBeenCalledExactlyOnceWith(40);
	});

	it('counts the failures among the mails of the job, also those it does not know', async () => {
		const { deps, list, ids } = setup();
		deps.fetchPage.mockResolvedValue(page([2, 1]));
		await list.open(() => ({ location: ['inbox'] }));
		deps.moveEnd.mockResolvedValue({ failed: 3, skipped: 0 });
		const all = list.move([mail(2)], 'archive', { job: 40, count: 3 });
		expect(await all.ended).toEqual({ failed: 3, unsure: false });
		expect(ids()).toEqual([2, 1]);
		const none = list.move([], 'archive', { job: 41, count: 3 });
		expect(await none.ended).toEqual({ failed: 3, unsure: false });
		expect(deps.moveEnd).toHaveBeenLastCalledWith(41);
	});

	it('leaves the mail where it went when another of the job failed, also in its undo', async () => {
		const { deps, list, ids } = setup();
		deps.fetchPage.mockResolvedValueOnce(page([2, 1])).mockResolvedValue(page([1]));
		await list.open(() => ({ location: ['inbox'] }));
		deps.moveEnd.mockResolvedValueOnce({ failed: 1, skipped: 0 });
		const move = list.move([mail(2)], 'archive', { job: 40, count: 3 });
		expect(await move.ended).toEqual({ failed: 1, unsure: false });
		expect(ids()).toEqual([1]);
		deps.fetchPage.mockResolvedValue(page([2, 1]));
		deps.moveEnd.mockResolvedValueOnce({ failed: 1, skipped: 0 });
		expect(await move.undo()).toEqual({ failed: 1, unsure: false });
		expect(ids()).toEqual([2, 1]);
	});

	it('undoes a job that moved nothing, and says when that did not start', async () => {
		const { deps, list } = setup();
		deps.fetchPage.mockResolvedValue(page([2, 1]));
		await list.open(() => ({ location: ['inbox'] }));
		const move = list.move([], 'inbox', { job: 40, count: 0 });
		await move.ended;
		deps.startUndo.mockResolvedValue(null);
		expect(await move.undo()).toEqual({ failed: 0, unsure: false, refused: true });
		expect(deps.startUndo).toHaveBeenCalledExactlyOnceWith(40);
	});

	it('puts the mails back on screen at once, and asks for it only after the other request', async () => {
		const { deps, list, ids } = setup();
		deps.fetchPage.mockResolvedValue(page([2, 1]));
		await list.open(() => ({ location: ['inbox'] }));
		const move = list.move([mail(2)], 'archive', { job: 40, count: 1 });
		await move.ended;
		const unmuted = deferred<void>();
		const undone = move.undo(unmuted.promise);
		expect(ids()).toEqual([2, 1]);
		await vi.advanceTimersByTimeAsync(10);
		expect(deps.startUndo).not.toHaveBeenCalled();
		unmuted.resolve();
		expect(await undone).toEqual({ failed: 0, unsure: false });
		expect(deps.startUndo).toHaveBeenCalledExactlyOnceWith(40);
	});
});

describe('correcting', () => {
	const done = () => Promise.resolve({});
	const byDate = (id: number, over: Partial<Mail> = {}) =>
		mail(id, { received_at: `2026-12-0${id}T09:00:00Z`, ...over });
	const listOf = (...items: Mail[]) => ({ items, total: items.length, next_before: null });

	it('shows a tag at once, and puts it back when it is refused', async () => {
		const { deps, list } = setup();
		deps.fetchPage.mockResolvedValueOnce(page([1]));
		await list.open(() => ({}));
		const answer = deferred<null>();
		const sent = list.correct(1, { tag: 'personal', is_phishing: false }, () => answer.promise);
		expect(list.items[0].tag).toBe('personal');
		answer.resolve(null);
		expect(await sent).toBeNull();
		expect(list.items[0].tag).toBe('work');
	});

	it('keeps what the server says it stored, rather than what was guessed', async () => {
		const { deps, list } = setup();
		deps.fetchPage.mockResolvedValueOnce(page([1]));
		await list.open(() => ({}));
		await list.correct(1, { tag: 'personal' }, () => Promise.resolve({ tag: 'newsletter' }));
		expect(list.items[0].tag).toBe('newsletter');
	});

	it('sends the corrections of a mail one after the other, and ends on the last', async () => {
		const { deps, list } = setup();
		deps.fetchPage.mockResolvedValueOnce(page([2, 1]));
		await list.open(() => ({}));
		const first = deferred<object | null>();
		const second = vi.fn(done);
		const other = vi.fn(done);
		const one = list.correct(1, { tag: 'personal' }, () => first.promise);
		const two = list.correct(1, { tag: 'newsletter' }, second);
		await list.correct(2, { tag: 'personal' }, other);
		// Another mail waits for nobody.
		expect(other).toHaveBeenCalled();
		expect(second).not.toHaveBeenCalled();
		first.resolve(null);
		expect([await one, await two]).toEqual([null, { tag: 'newsletter' }]);
		expect(second).toHaveBeenCalledTimes(1);
		expect(list.items.map((one) => one.tag)).toEqual(['personal', 'newsletter']);
	});

	it('goes on with the next one when a request breaks', async () => {
		const { deps, list } = setup();
		deps.fetchPage.mockResolvedValueOnce(page([1]));
		await list.open(() => ({}));
		const broken = list.correct(1, { tag: 'personal' }, () => Promise.reject(new TypeError()));
		const next = list.correct(1, { tag: 'newsletter' }, done);
		expect([await broken, await next]).toEqual([null, { tag: 'newsletter' }]);
		expect(list.items[0].tag).toBe('newsletter');
	});

	it('holds back the third too while the second is on its way', async () => {
		const { deps, list } = setup();
		deps.fetchPage.mockResolvedValueOnce(page([1]));
		await list.open(() => ({}));
		const [first, second] = [deferred<object>(), deferred<object>()];
		const one = list.correct(1, { tag: 'personal' }, () => first.promise);
		const two = list.correct(1, { tag: 'newsletter' }, () => second.promise);
		first.resolve({});
		await one;
		const third = vi.fn(done);
		const three = list.correct(1, { tag: 'important' }, third);
		await vi.advanceTimersByTimeAsync(0);
		expect(third).not.toHaveBeenCalled();
		second.resolve({});
		await Promise.all([two, three]);
		expect(list.items[0].tag).toBe('important');
	});

	it('goes back to what the server has when there was nothing to send', async () => {
		const { deps, list, ids } = setup();
		deps.fetchPage.mockResolvedValueOnce(page([1]));
		await list.open(() => ({ tag: ['work'] }));
		const end = await list.correct(1, { tag: 'personal' }, () => Promise.resolve('nothing'));
		expect(end).toBe('nothing');
		expect(ids()).toEqual([1]);
		expect(list.items[0].tag).toBe('work');
		expect(list.choice(1, -1)).toEqual({});
	});

	it('takes the mail out of its filter when only the second of two is refused', async () => {
		const { deps, list, ids } = setup();
		deps.fetchPage.mockResolvedValueOnce(page([2, 1]));
		await list.open(() => ({ tag: ['work'] }));
		const one = list.correct(1, { tag: 'personal' }, done);
		const two = list.correct(1, { tag: 'newsletter' }, () => Promise.resolve(null));
		await Promise.all([one, two]);
		expect(ids()).toEqual([2]);
		expect(list.total).toBe(1);
	});

	it.each<[string, MailQuery, Partial<Mail>, Partial<Mail>]>([
		['another tag', { tag: ['work'] }, {}, { tag: 'personal' }],
		['no tag', { untagged: true }, { tag: null }, { tag: 'work' }],
		[
			'a tag asked for with no tag',
			{ untagged: true, tag: ['spam'] },
			{ tag: null },
			{ tag: 'work' }
		],
		[
			'not sorted',
			{ sort_failed: true },
			{ tag: null, sorted: false },
			{ tag: 'work', sorted: true }
		],
		['sorted', { tagged: true }, {}, { tag: null }],
		['phishing', { phishing: true }, { is_phishing: true }, { is_phishing: false }],
		['spam hidden, tagged spam', { hide_spam: true }, {}, { tag: 'spam' }],
		['spam hidden, phishing', { hide_spam: true }, {}, { is_phishing: true }]
	])('takes the mail out of a filter it no longer matches: %s', async (_, query, was, choice) => {
		const { deps, list, ids } = setup();
		deps.fetchPage.mockResolvedValueOnce(listOf(byDate(2, was), byDate(1, was)));
		await list.open(() => query);
		expect(ids()).toEqual([2, 1]);
		list.hold(1);
		await list.correct(2, choice, done);
		await list.correct(1, choice, done);
		// The open one stays until it is closed.
		expect(ids()).toEqual([1]);
		expect(list.total).toBe(0);
		list.hold(null);
		expect(ids()).toEqual([]);
	});

	it.each<[MailQuery, Partial<Mail>, Partial<Mail>]>([
		[{ tag: ['work', 'personal'] }, {}, { tag: 'personal' }],
		[{ tag: ['work'], untagged: true }, {}, { tag: null }],
		[{ tagged: true }, {}, { tag: 'spam' }],
		[{ hide_spam: true }, {}, { tag: 'personal' }],
		[{ phishing: true }, { is_phishing: true }, { tag: 'personal' }],
		[{ sort_failed: true }, { tag: null, sorted: false }, { is_phishing: true }],
		[{}, {}, { tag: 'spam', is_phishing: true }]
	])('keeps it where it still matches: %o, %o', async (query, was, choice) => {
		const { deps, list, ids } = setup();
		deps.fetchPage.mockResolvedValueOnce(listOf(byDate(1, was)));
		await list.open(() => query);
		await list.correct(1, choice, done);
		expect(ids()).toEqual([1]);
	});

	it('is known to the open mail and to a page asked for before the answer', async () => {
		const { deps, list } = setup();
		const slow = deferred<ReturnType<typeof page>>();
		deps.fetchPage.mockResolvedValueOnce(page([1])).mockReturnValueOnce(slow.promise);
		await list.open(() => ({}));
		const since = list.stamp();
		const reading = list.refresh();
		await list.correct(1, { tag: null, is_phishing: true }, done);
		expect(list.choice(1, since)).toEqual({ tag: null, is_phishing: true });
		expect(list.choice(1, list.stamp())).toEqual({});
		slow.resolve(page([1]));
		await reading;
		expect(list.items[0]).toMatchObject({ tag: null, is_phishing: true });
	});

	it('confirms spam in parts, and names the mails that changed', async () => {
		const { deps, list } = setup();
		const all = Array.from({ length: MARK_MAX + 2 }, (_, at) => at + 1);
		deps.confirmSpam.mockResolvedValueOnce([1, 2]).mockResolvedValueOnce(null);
		deps.fetchPage.mockResolvedValue(page([1]));
		await list.open(() => ({}));
		const end = await list.confirm(all, true);
		expect(deps.confirmSpam.mock.calls.map(([ids]) => ids.length)).toEqual([MARK_MAX, 2]);
		expect(end).toEqual({ changed: [1, 2], failed: 2, lost: [] });
	});

	it('takes a confirmation back only where it changed something, once it is known', async () => {
		const { deps, list } = setup();
		deps.fetchPage.mockResolvedValue(page([3, 2, 1]));
		await list.open(() => ({}));
		const answer = deferred<number[]>();
		deps.confirmSpam.mockReturnValueOnce(answer.promise);
		const first = list.confirm([3, 2], true);
		expect(list.items.map((one) => one.spam_confirmed)).toEqual([true, true, false]);
		const back = list.confirm(
			[3, 2],
			false,
			first.then(({ changed }) => changed)
		);
		expect(list.items.map((one) => one.spam_confirmed)).toEqual([false, false, false]);
		expect(deps.confirmSpam).toHaveBeenCalledTimes(1);
		answer.resolve([2]);
		expect(await back).toEqual({ changed: [2], failed: 0, lost: [] });
		expect(deps.confirmSpam.mock.calls[1]).toEqual([[2], false]);
	});

	it('counts as failed only the mails it had to take back', async () => {
		const { deps, list } = setup();
		deps.fetchPage.mockResolvedValue(page([3, 2, 1]));
		await list.open(() => ({}));
		deps.leaveOut.mockResolvedValueOnce(null);
		const end = await list.leaveOut([3, 2, 1], false, Promise.resolve([2]));
		expect(end).toEqual({ changed: [], failed: 1, lost: [] });
	});

	it('asks nothing to take back a confirmation that changed nothing', async () => {
		const { deps, list } = setup();
		deps.fetchPage.mockResolvedValue(page([1]));
		await list.open(() => ({}));
		await list.confirm([1], false, Promise.resolve([]));
		expect(deps.confirmSpam).not.toHaveBeenCalled();
	});

	it('says whose confirmation may have been taken, when no answer came', async () => {
		const { deps, list } = setup();
		deps.fetchPage.mockResolvedValue(page([1]));
		deps.confirmSpam.mockRejectedValueOnce(new TypeError());
		await list.open(() => ({}));
		expect(await list.confirm([1], true)).toEqual({ changed: [], failed: 1, lost: [1] });
		expect(list.items[0].spam_confirmed).toBe(false);
	});

	it('reads the list again when some mails were left alone', async () => {
		const { deps, list } = setup();
		deps.fetchPage.mockResolvedValue(page([2, 1]));
		deps.confirmSpam.mockResolvedValueOnce([2]);
		await list.open(() => ({}));
		await list.confirm([2, 1], true);
		expect(deps.fetchPage).toHaveBeenCalledTimes(2);
	});

	it('takes a mail left out from a list of those counted, and Undo brings it back', async () => {
		const { deps, list, ids } = setup();
		deps.fetchPage.mockResolvedValue(page([2, 1]));
		await list.open(() => ({ left_out: false }));
		const first = list.leaveOut([2], true);
		expect(list.items[0].left_out).toBe(true);
		expect((await first).changed).toEqual([2]);
		expect(ids()).toEqual([1]);
		expect(list.total).toBe(1);
		deps.fetchPage.mockResolvedValue(page([2, 1]));
		await list.leaveOut([2], false, Promise.resolve([2]));
		// The server announces every change.
		list.changed();
		await vi.advanceTimersByTimeAsync(CHANGES_MS);
		expect(ids()).toEqual([2, 1]);
		expect(deps.leaveOut.mock.calls).toEqual([
			[[2], true],
			[[2], false]
		]);
	});

	it('takes a mail counted again from a list of those left out', async () => {
		const { deps, list, ids } = setup();
		const some = {
			...page([2, 1]),
			items: [mail(2, { left_out: true }), mail(1, { left_out: true })]
		};
		deps.fetchPage.mockResolvedValue(some);
		await list.open(() => ({ left_out: true }));
		await list.leaveOut([1], false);
		expect(ids()).toEqual([2]);
	});

	// The server confirms a mail that the user sends to the junk, and only there.
	it.each<[Partial<Mail>, 'junk' | 'inbox', boolean]>([
		[{ location: 'inbox' }, 'junk', true],
		[{ location: 'junk', spam_confirmed: true }, 'inbox', false]
	])('is not outdated by a move that changes the confirmation: %o', async (was, to, confirmed) => {
		const { deps, list } = setup();
		const query = () => ({ location: ['inbox', 'junk'] as ('inbox' | 'junk')[] });
		deps.fetchPage
			.mockResolvedValueOnce(listOf(byDate(1, was)))
			.mockResolvedValue(listOf(byDate(1, { location: to, spam_confirmed: confirmed })));
		await list.open(query);
		await list.move([list.items[0]], to).ended;
		expect(list.items[0].spam_confirmed).toBe(confirmed);
		deps.mayRefresh.mockReturnValue(false);
		list.changed();
		await vi.advanceTimersByTimeAsync(CHANGES_MS);
		expect(list.outdated).toBe(false);
	});
});

it('puts a mail back in the junk as it was, confirmed or not', async () => {
	const { deps, list } = setup();
	const there = (over: Partial<Mail>) => ({ ...page([1]), items: [mail(1, over)] });
	deps.fetchPage
		.mockResolvedValueOnce(there({ location: 'junk' }))
		.mockResolvedValueOnce(there({ location: 'inbox' }));
	await list.open(() => ({ location: ['inbox', 'junk'] }));
	const move = list.move([list.items[0]], 'inbox');
	await move.ended;
	await list.refresh();
	deps.mayRefresh.mockReturnValue(false);
	await move.undo();
	expect(list.items[0]).toMatchObject({ location: 'junk', spam_confirmed: false });
});

describe('what the open mail tells', () => {
	const read = (over: Partial<Mail> = {}) => mail(2, over);

	/** The open mail, which the list no longer has. */
	async function kept() {
		const all = setup();
		all.deps.fetchPage.mockResolvedValueOnce(page([3, 2, 1])).mockResolvedValue(page([3, 1]));
		await all.list.open(() => ({}));
		all.list.hold(2);
		await all.list.refresh();
		return { ...all, row: () => all.list.items.find((one) => one.id === 2)! };
	}

	it.each<Partial<Mail>>([
		{ is_read: true },
		{ locked: true },
		{ muted: true },
		{ tag: 'personal' },
		{ tag: null, sorted: false },
		{ is_phishing: true },
		{ spam_confirmed: true }
	])('refreshes the row kept for it: %o', async (over) => {
		const { list, row } = await kept();
		list.learn(read(over), list.stamp());
		expect(row()).toEqual(read(over));
	});

	it('holds when the mail leaves the list only after', async () => {
		const { deps, list } = setup();
		deps.fetchPage.mockResolvedValueOnce(page([2, 1])).mockResolvedValue(page([1]));
		await list.open(() => ({}));
		list.hold(2);
		list.learn(read({ is_read: true }), list.stamp());
		// Listed, it is as the list says.
		expect(list.items[0].is_read).toBe(false);
		await list.refresh();
		expect(list.items[0].is_read).toBe(true);
	});

	it('does not undo a choice made after the facts were asked for', async () => {
		const { deps, list, row } = await kept();
		const since = list.stamp();
		await list.lock([2], true);
		list.learn(read(), since);
		expect(row().locked).toBe(true);
		const put = deferred<boolean>();
		deps.markOne.mockReturnValueOnce(put.promise);
		const marked = list.mark([2], true);
		list.learn(read(), list.stamp());
		expect(row().is_read).toBe(true);
		put.resolve(false);
		await marked;
		expect(row().is_read).toBe(false);
	});

	it('is changed by what is chosen after it', async () => {
		const { list, row } = await kept();
		list.learn(read({ locked: true }), list.stamp());
		await list.lock([2], false);
		expect(row().locked).toBe(false);
	});

	it('says nothing of another mail', async () => {
		const { list, row } = await kept();
		list.learn(mail(7, { locked: true }), list.stamp());
		expect(row().locked).toBe(false);
		list.learn(read({ locked: true }), list.stamp());
		list.hold(1);
		list.hold(null);
		expect(list.items.map((one) => one.locked)).toEqual([false, false]);
	});
});

describe('moving', () => {
	const inbox = () => ({ location: ['inbox' as const] });

	async function opened(ids: number[], query: () => MailQuery = inbox, total?: number) {
		const all = setup();
		all.deps.fetchPage.mockResolvedValue(page(ids, null, total));
		await all.list.open(query);
		return all;
	}

	it('takes the mails out at once, and out of the count', async () => {
		const { deps, list, ids } = await opened([3, 2, 1], inbox, 9);
		const end = deferred<{ failed: number; skipped: number }>();
		deps.moveEnd.mockReturnValueOnce(end.promise);
		const { ended } = list.move([mail(3), mail(1)], 'archive');
		expect(ids()).toEqual([2]);
		expect(list.total).toBe(7);
		await vi.waitFor(() => expect(deps.moveEnd).toHaveBeenCalledWith(20));
		expect(deps.startMove).toHaveBeenCalledWith([3, 1], 'archive');
		end.resolve({ failed: 0, skipped: 0 });
		expect(await ended).toEqual({ failed: 0, unsure: false });
		expect(ids()).toEqual([2]);
		expect(deps.fetchPage).toHaveBeenCalledTimes(1);
	});

	it.each([
		['everywhere', {}, 'archive', true],
		['everywhere', {}, 'trash', false],
		['everywhere', {}, 'junk', false],
		['the archive too', { location: ['inbox', 'archive'] }, 'archive', true],
		['a folder', { folder: ['1:Clients'] }, 'archive', false]
	] as const)('under %s (%o), a mail sent to %s', async (_, query, to, stays) => {
		const { deps, list, ids } = await opened([2, 1], () => query as unknown as MailQuery);
		await list.move([mail(2)], to).ended;
		expect(ids()).toEqual(stays ? [2, 1] : [1]);
		if (!stays) return;
		expect(list.items[0]).toMatchObject({ location: to });
		expect(list.movedHere(list.items[0])).toBe(true);
		// The row still says it once the server has given the new place itself.
		deps.fetchPage.mockResolvedValue({ ...page([]), items: [mail(2, { location: to }), mail(1)] });
		await list.refresh();
		expect(list.movedHere(list.items[0])).toBe(true);
	});

	it('does not believe a page asked for before the move', async () => {
		const { deps, list, ids } = await opened([2, 1]);
		const slow = deferred<ReturnType<typeof page>>();
		deps.fetchPage.mockReturnValueOnce(slow.promise);
		const refresh = list.refresh();
		await list.move([mail(2)], 'archive').ended;
		slow.resolve(page([2, 1]));
		await refresh;
		expect(ids()).toEqual([1]);
		expect(list.total).toBe(1);
		// One asked for since is right: the mail came back.
		await list.refresh();
		expect(ids()).toEqual([2, 1]);
		expect(list.movedHere(list.items[0])).toBe(false);
	});

	it('knows for the open mail what an answer on its way cannot', async () => {
		const { deps, list } = await opened([1]);
		const since = list.stamp();
		const end = deferred<{ failed: number; skipped: number }>();
		deps.moveEnd.mockReturnValueOnce(end.promise);
		const { ended } = list.move([mail(1)], 'junk');
		const place = { location: 'junk', folder_path: null };
		expect(list.place(1, list.stamp())).toEqual(place);
		end.resolve({ failed: 0, skipped: 0 });
		await ended;
		expect(list.place(1, since)).toEqual(place);
		expect(list.place(1, list.stamp())).toBeUndefined();
	});

	it('brings back the mails of a job that did not start, or took none', async () => {
		const { deps, list, ids } = await opened([2, 1]);
		deps.startMove.mockRejectedValueOnce(new TypeError());
		const { ended } = list.move([mail(2)], 'trash');
		expect(ids()).toEqual([1]);
		expect(await ended).toEqual({ failed: 1, unsure: false });
		expect(ids()).toEqual([2, 1]);
		deps.moveEnd.mockResolvedValueOnce({ failed: 2, skipped: 0 });
		expect(await list.move([mail(2), mail(1)], 'trash').ended).toEqual({
			failed: 2,
			unsure: false
		});
		expect(ids()).toEqual([2, 1]);
		// Nothing moved: the list on screen is right as it is.
		expect(deps.fetchPage).toHaveBeenCalledTimes(1);
	});

	it.each([
		['some failed', { failed: 1, skipped: 0 }, { failed: 1, unsure: false }],
		['some were left alone', { failed: 0, skipped: 1 }, { failed: 0, unsure: false }],
		['nobody can say', null, { failed: 0, unsure: true }]
	])('reads the list again when %s', async (_, end, said) => {
		const { deps, list, ids } = await opened([3, 2, 1]);
		deps.moveEnd.mockResolvedValueOnce(end);
		deps.fetchPage.mockResolvedValue(page([3, 1]));
		expect(await list.move([mail(3), mail(2)], 'archive').ended).toEqual(said);
		expect(ids()).toEqual([3, 1]);
	});

	it('offers to read it again when the user is further down', async () => {
		const { deps, list, ids } = await opened([3, 2, 1]);
		deps.moveEnd.mockResolvedValueOnce({ failed: 1, skipped: 0 });
		deps.mayRefresh.mockReturnValue(false);
		await list.move([mail(3), mail(2)], 'archive').ended;
		expect(ids()).toEqual([1]);
		expect(list.outdated).toBe(true);
	});

	it('is not outdated by its own moves', async () => {
		const { deps, list } = await opened([3, 2, 1]);
		deps.mayRefresh.mockReturnValue(false);
		await list.move([mail(3)], 'archive').ended;
		deps.fetchPage.mockResolvedValue(page([2, 1]));
		list.changed();
		await vi.advanceTimersByTimeAsync(CHANGES_MS);
		expect(list.outdated).toBe(false);
		deps.fetchPage.mockResolvedValue(page([4, 2, 1]));
		list.changed();
		await vi.advanceTimersByTimeAsync(CHANGES_MS);
		expect(list.outdated).toBe(true);
	});

	it('goes on with the next page once every mail has left', async () => {
		const { deps, list, ids } = setup();
		deps.fetchPage
			.mockResolvedValueOnce(page([4, 3], '3', 4))
			.mockResolvedValueOnce(page([2, 1], null, 4));
		await list.open(inbox);
		await list.move([mail(4), mail(3)], 'archive').ended;
		expect(ids()).toEqual([2, 1]);
		expect(list.total).toBe(2);
	});

	it('puts back at once what it undoes, even before the job has ended', async () => {
		const { deps, list, ids } = await opened([2, 1]);
		const end = deferred<{ failed: number; skipped: number }>();
		deps.moveEnd.mockReturnValueOnce(end.promise);
		const move = list.move([mail(2)], 'archive');
		const undone = move.undo();
		expect(ids()).toEqual([2, 1]);
		expect(list.movedHere(list.items[0])).toBe(false);
		await vi.waitFor(() => expect(deps.startUndo).toHaveBeenCalledWith(20));
		end.resolve({ failed: 0, skipped: 1 });
		expect(await undone).toEqual({ failed: 0, unsure: false });
		expect(await move.ended).toEqual({ failed: 0, unsure: false });
		expect(ids()).toEqual([2, 1]);
	});

	it('undoes a job that was still starting, and starts no other', async () => {
		const many = Array.from({ length: MARK_MAX + 1 }, (_, at) => at + 1);
		const { deps, list } = await opened(many);
		const start = deferred<number>();
		deps.startMove.mockReturnValueOnce(start.promise);
		const move = list.move(
			many.map((id) => mail(id)),
			'archive'
		);
		const undone = move.undo();
		expect(deps.startUndo).not.toHaveBeenCalled();
		start.resolve(20);
		await undone;
		await move.ended;
		expect(deps.startUndo.mock.calls).toEqual([[20]]);
		expect(deps.startMove).toHaveBeenCalledTimes(1);
	});

	it('moves more than the server takes in several jobs, undone together', async () => {
		const many = Array.from({ length: MARK_MAX + 1 }, (_, at) => at + 1);
		const { deps, list } = await opened(many);
		deps.startMove.mockResolvedValueOnce(30).mockResolvedValueOnce(31);
		const move = list.move(
			many.map((id) => mail(id)),
			'archive'
		);
		await move.ended;
		expect(deps.startMove.mock.calls.map(([ids]) => (ids as number[]).length)).toEqual([
			MARK_MAX,
			1
		]);
		await move.undo();
		expect(deps.startUndo.mock.calls).toEqual([[30], [31]]);
		expect(list.items).toHaveLength(MARK_MAX + 1);
	});

	it.each([
		['did not start', null, undefined, { failed: 1, unsure: false, refused: true }, 1],
		['left the mail where it is', 21, { failed: 0, skipped: 1 }, { failed: 1, unsure: false }, 1],
		['ended nobody knows how', 21, null, { failed: 0, unsure: true }, 2]
	])('says when the undo %s', async (_, job, end, said, reads) => {
		const { deps, list, ids } = await opened([2, 1]);
		const move = list.move([mail(2)], 'archive');
		await move.ended;
		deps.fetchPage.mockResolvedValue(page([1]));
		deps.startUndo.mockResolvedValueOnce(job);
		if (end !== undefined) deps.moveEnd.mockResolvedValueOnce(end);
		expect(await move.undo()).toEqual(said);
		expect(ids()).toEqual([1]);
		// It is read again only when nobody can say.
		expect(deps.fetchPage).toHaveBeenCalledTimes(reads);
	});

	it('lets the open mail go when it is the one that moved', async () => {
		const { deps, list, ids } = await opened([2, 1], () => ({
			location: ['inbox'],
			unread: true
		}));
		list.hold(2);
		deps.fetchPage.mockResolvedValue(page([1]));
		await list.refresh();
		expect(ids()).toEqual([2, 1]);
		await list.move([mail(2)], 'archive').ended;
		expect(ids()).toEqual([1]);
	});

	/** 6 mails on two pages. */
	async function twoPages(query: () => MailQuery = inbox) {
		const all = setup();
		all.deps.fetchPage
			.mockResolvedValueOnce(page([6, 5, 4], '4', 6))
			.mockResolvedValueOnce(page([3, 2, 1], null, 6));
		await all.list.open(query);
		await all.list.more();
		return all;
	}
	async function told(list: ReturnType<typeof createMailList>) {
		list.changed();
		await vi.advanceTimersByTimeAsync(CHANGES_MS);
	}

	it('counts right once more is loaded after a move, and after its undo', async () => {
		const { deps, list } = setup();
		deps.fetchPage.mockResolvedValueOnce(page([6, 5, 4], '4', 6));
		await list.open(inbox);
		const move = list.move([mail(6)], 'archive');
		await move.ended;
		deps.fetchPage.mockResolvedValueOnce(page([3, 2, 1], null, 5));
		await list.more();
		expect([list.items.length, list.total]).toEqual([5, 5]);
		deps.fetchPage.mockResolvedValue(page([5, 4, 3], '3', 5));
		await told(list);
		expect(list.outdated).toBe(false);
		await move.undo();
		expect([list.items.length, list.total]).toEqual([6, 6]);
	});

	it('is not outdated by a mail it still shows, moved here', async () => {
		const { deps, list } = await twoPages(() => ({}));
		await list.move([mail(6)], 'archive').ended;
		const now = page([6, 5, 4], '4', 6);
		now.items[0] = mail(6, { location: 'archive' });
		deps.fetchPage.mockResolvedValue(now);
		await told(list);
		expect(list.outdated).toBe(false);
	});

	it('waits for the end of a move to say that it is outdated', async () => {
		const { deps, list } = await twoPages();
		const end = deferred<{ failed: number; skipped: number }>();
		deps.moveEnd.mockReturnValueOnce(end.promise);
		const { ended } = list.move([mail(6), mail(2)], 'archive');
		// 6 has moved, 2 not yet.
		deps.fetchPage.mockResolvedValue(page([5, 4, 3], '3', 5));
		await told(list);
		expect(list.outdated).toBe(false);
		// Not even asked: the answer would say nothing yet.
		expect(deps.fetchPage).toHaveBeenCalledTimes(2);
		deps.fetchPage.mockResolvedValue(page([7, 5, 4], '4', 5));
		end.resolve({ failed: 0, skipped: 0 });
		await ended;
		await vi.advanceTimersByTimeAsync(CHANGES_MS);
		expect(list.outdated).toBe(true);
	});

	it('takes the right count at the next change when a page came during a move', async () => {
		const { deps, list } = setup();
		deps.fetchPage.mockResolvedValueOnce(page([6, 5, 4], '4', 6));
		await list.open(inbox);
		const end = deferred<{ failed: number; skipped: number }>();
		deps.moveEnd.mockReturnValueOnce(end.promise);
		const { ended } = list.move([mail(6), mail(5)], 'archive');
		// The server had moved one of the two.
		deps.fetchPage.mockResolvedValueOnce(page([3, 2, 1], null, 5));
		await list.more();
		end.resolve({ failed: 0, skipped: 0 });
		await ended;
		deps.fetchPage.mockResolvedValue(page([4, 3, 2], '2', 4));
		await told(list);
		expect([list.total, list.outdated]).toEqual([4, false]);
	});

	it('goes on when a page read again holds only mails still moving', async () => {
		const { deps, list, ids } = await twoPages();
		deps.moveEnd.mockReturnValueOnce(new Promise(() => {}));
		void list.move([mail(6), mail(5), mail(4)], 'archive');
		deps.fetchPage
			.mockResolvedValueOnce(page([6, 5, 4], '4', 6))
			.mockResolvedValueOnce(page([3, 2, 1], null, 6));
		await list.open(inbox);
		await vi.advanceTimersByTimeAsync(0);
		expect(ids()).toEqual([3, 2, 1]);
		expect(list.total).toBe(3);
	});

	it('shows again a mail undone after the list was read without it', async () => {
		const { deps, list, ids } = await opened([2, 1]);
		const move = list.move([mail(2)], 'archive');
		await move.ended;
		deps.fetchPage.mockResolvedValue(page([1]));
		await list.refresh();
		deps.fetchPage.mockResolvedValue(page([2, 1]));
		await move.undo();
		expect(ids()).toEqual([2, 1]);
		expect(list.total).toBe(2);
	});

	it('shows again a mail undone while the list was being read without it', async () => {
		const { deps, list, ids } = await opened([2, 1]);
		const move = list.move([mail(2)], 'archive');
		await move.ended;
		const slow = deferred<ReturnType<typeof page>>();
		deps.fetchPage.mockReturnValueOnce(slow.promise).mockResolvedValue(page([2, 1]));
		const refresh = list.refresh();
		await move.undo();
		slow.resolve(page([1]));
		await refresh;
		expect(ids()).toEqual([2, 1]);
	});

	it('says when a move, its undo or their jobs answer with an error', async () => {
		const { deps, list } = await opened([2, 1]);
		deps.moveEnd.mockRejectedValueOnce(new TypeError());
		const move = list.move([mail(2)], 'archive');
		expect(await move.ended).toEqual({ failed: 0, unsure: true });
		deps.moveEnd.mockRejectedValueOnce(new TypeError());
		expect(await move.undo()).toEqual({ failed: 0, unsure: true });
		const other = list.move([mail(1)], 'archive');
		await other.ended;
		deps.startUndo.mockRejectedValueOnce(new TypeError());
		expect(await other.undo()).toEqual({ failed: 1, unsure: false, refused: true });
	});

	/** 3 mails of 6, the first page. */
	async function firstPage(query: () => MailQuery = inbox) {
		const all = setup();
		all.deps.fetchPage.mockResolvedValueOnce(page([6, 5, 4], '4', 6));
		await all.list.open(query);
		return all;
	}

	it('counts a mail that came back since it was moved', async () => {
		const { deps, list } = await firstPage();
		await list.move([mail(6)], 'archive').ended;
		deps.fetchPage.mockResolvedValueOnce(page([6, 5, 4], '4', 6));
		await list.refresh();
		deps.fetchPage.mockResolvedValueOnce(page([3, 2, 1], null, 6));
		await list.more();
		expect([list.items.length, list.total]).toEqual([6, 6]);
	});

	it('counts a mail that the filters still show where it went', async () => {
		const { deps, list } = await firstPage(() => ({}));
		await list.move([mail(6)], 'archive').ended;
		deps.fetchPage.mockResolvedValueOnce(page([3, 2, 1], null, 6));
		await list.more();
		expect([list.items.length, list.total]).toEqual([6, 6]);
	});

	it('shows a mail of the next page that came back since it was moved', async () => {
		const { deps, list, ids } = await firstPage();
		await list.move([mail(3)], 'archive').ended;
		deps.fetchPage.mockResolvedValueOnce(page([3, 2, 1], null, 6));
		await list.more();
		expect(ids()).toEqual([6, 5, 4, 3, 2, 1]);
		expect(list.total).toBe(6);
	});

	it('takes the right count at the next change when a move ended before its page came', async () => {
		const { deps, list } = await firstPage();
		const slow = deferred<ReturnType<typeof page>>();
		deps.fetchPage.mockReturnValueOnce(slow.promise);
		const more = list.more();
		await list.move([mail(6)], 'archive').ended;
		slow.resolve(page([3, 2, 1], null, 5));
		await more;
		deps.fetchPage.mockResolvedValue(page([5, 4, 3], '3', 5));
		await told(list);
		expect([list.total, list.outdated]).toEqual([5, false]);
	});

	it('looks again when a move crossed its look at the list', async () => {
		const { deps, list } = await twoPages();
		const slow = deferred<ReturnType<typeof page>>();
		deps.fetchPage.mockReturnValueOnce(slow.promise);
		await told(list);
		await list.move([mail(6)], 'archive').ended;
		deps.fetchPage.mockResolvedValue(page([5, 4, 3], '3', 5));
		slow.resolve(page([6, 5, 4], '4', 6));
		await vi.advanceTimersByTimeAsync(0);
		expect(list.outdated).toBe(false);
		await vi.advanceTimersByTimeAsync(CHANGES_MS);
		expect(list.outdated).toBe(false);
		expect(deps.fetchPage).toHaveBeenCalledTimes(4);
	});

	it('does not count twice a mail that left by a move, then by its reading', async () => {
		const { deps, list } = await firstPage(() => ({ location: ['inbox'], unread: true }));
		await list.move([mail(6)], 'archive').ended;
		deps.fetchPage.mockResolvedValueOnce(page([3, 2, 1], null, 5));
		await list.more();
		await list.mark([6], true);
		expect([list.items.length, list.total]).toEqual([5, 5]);
	});

	it('says no more of a move under other filters, nor once undone', async () => {
		const { deps, list } = await opened([2, 1], () => ({}));
		const there = { ...page([]), items: [mail(2, { location: 'archive' }), mail(1)] };
		const move = list.move([mail(2)], 'archive');
		await move.ended;
		await move.undo();
		deps.fetchPage.mockResolvedValue(there);
		await list.refresh();
		expect(list.movedHere(list.items[0])).toBe(false);
		await list.move([mail(2, { location: 'archive' })], 'inbox').ended;
		deps.fetchPage.mockResolvedValue(page([2, 1]));
		await list.open(() => ({}));
		expect(list.movedHere(list.items[0])).toBe(false);
	});

	it('offers a mail undone after the list was read without it, further down', async () => {
		const { deps, list, ids } = await opened([2, 1]);
		const move = list.move([mail(2)], 'archive');
		await move.ended;
		deps.fetchPage.mockResolvedValue(page([1]));
		await list.refresh();
		deps.mayRefresh.mockReturnValue(false);
		deps.fetchPage.mockResolvedValue(page([2, 1]));
		await move.undo();
		await vi.advanceTimersByTimeAsync(CHANGES_MS);
		expect(ids()).toEqual([1]);
		expect(list.outdated).toBe(true);
	});

	it('keeps the last place asked when an older move ends after it', async () => {
		const { deps, list } = await opened([2, 1]);
		const first = deferred<{ failed: number; skipped: number }>();
		deps.moveEnd.mockReturnValueOnce(first.promise).mockReturnValueOnce(new Promise(() => {}));
		const { ended } = list.move([mail(2)], 'archive');
		void list.move([mail(2, { location: 'archive' })], 'trash');
		first.resolve({ failed: 0, skipped: 0 });
		await ended;
		expect(list.place(2, list.stamp())).toMatchObject({ location: 'trash' });
	});

	it('goes on with a long move once the screen is left', async () => {
		const many = Array.from({ length: MARK_MAX + 1 }, (_, at) => mail(at + 1));
		const { deps, list } = await opened([2, 1]);
		const { ended } = list.move(many, 'archive');
		list.stop();
		await ended;
		expect(deps.startMove).toHaveBeenCalledTimes(2);
	});
});

describe('settling', () => {
	const reply = (id: number) => ({ id, state: 'to_reply' as const });
	const some = (...items: Mail[]) => ({ items, total: items.length, next_before: null });

	it('ends each state at once, and Undo names the earlier mails too', async () => {
		const { deps, list } = setup();
		deps.fetchPage.mockResolvedValue(some(mail(3, { to_reply: true }), mail(2, { waiting: true })));
		await list.open(() => ({}));
		deps.settle.mockResolvedValueOnce([3, 1]);
		const mails = [reply(3), { id: 2, state: 'waiting' as const }];
		const first = list.settle(mails, true);
		expect(list.items.map((one) => one.to_reply || one.waiting)).toEqual([false, false]);
		const end = await first;
		expect(end).toEqual({ changed: [3, 2], failed: 0, lost: [], others: [1] });
		const back = await list.settle(mails, false, Promise.resolve([3, 2, 1]));
		expect(list.items.map((one) => [one.to_reply, one.waiting])).toEqual([
			[true, false],
			[false, true]
		]);
		expect(back.failed).toBe(0);
		expect(deps.settle.mock.calls).toEqual([
			[[3], true],
			[[2], true],
			[[3], false],
			[[2], false],
			[[1], false]
		]);
	});

	it('leaves the list of the mails to reply', async () => {
		const { deps, list, ids } = setup();
		deps.fetchPage.mockResolvedValue(
			some(mail(2, { to_reply: true }), mail(1, { to_reply: true }))
		);
		await list.open(() => ({ to_reply: true }));
		await list.settle([reply(2)], true);
		expect(ids()).toEqual([1]);
		expect(list.total).toBe(1);
	});

	it('leaves the list of the mails that wait', async () => {
		const { deps, list, ids } = setup();
		deps.fetchPage.mockResolvedValue(some(mail(2, { waiting: true }), mail(1, { waiting: true })));
		await list.open(() => ({ waiting: true }));
		await list.settle([{ id: 2, state: 'waiting' }], true);
		expect(ids()).toEqual([1]);
		expect(list.total).toBe(1);
	});

	it('is taken back once the first request is answered, not before', async () => {
		const { deps, list } = setup();
		deps.fetchPage.mockResolvedValue(some(mail(2, { to_reply: true })));
		await list.open(() => ({}));
		const answer = deferred<number[]>();
		deps.settle.mockReturnValueOnce(answer.promise);
		const first = list.settle([reply(2)], true);
		const back = list.settle(
			[reply(2)],
			false,
			first.then(({ changed }) => changed)
		);
		await vi.advanceTimersByTimeAsync(0);
		expect(deps.settle).toHaveBeenCalledTimes(1);
		answer.resolve([2]);
		await back;
		expect(deps.settle.mock.calls).toEqual([
			[[2], true],
			[[2], false]
		]);
		expect(list.items[0].to_reply).toBe(true);
	});

	it('never overtakes an earlier request', async () => {
		const { deps, list } = setup();
		deps.fetchPage.mockResolvedValue(some(mail(2, { to_reply: true })));
		await list.open(() => ({}));
		const answer = deferred<number[]>();
		deps.settle.mockReturnValueOnce(answer.promise);
		const first = list.settle([reply(2)], true);
		const second = list.settle([reply(2)], false);
		await vi.advanceTimersByTimeAsync(0);
		expect(deps.settle).toHaveBeenCalledTimes(1);
		answer.resolve([2]);
		await Promise.all([first, second]);
		expect(deps.settle).toHaveBeenLastCalledWith([2], false);
	});

	it('says which mails may have changed when no answer came', async () => {
		const { deps, list } = setup();
		deps.fetchPage.mockResolvedValue(some(mail(2, { to_reply: true })));
		await list.open(() => ({}));
		deps.settle.mockRejectedValueOnce(new TypeError());
		const end = await list.settle([reply(2)], true);
		expect(end).toEqual({ changed: [], failed: 1, lost: [2], others: [] });
	});

	it('comes back when the server refuses', async () => {
		const { deps, list } = setup();
		deps.fetchPage.mockResolvedValue(some(mail(2, { to_reply: true })));
		deps.settle.mockResolvedValueOnce(null);
		await list.open(() => ({ to_reply: true }));
		expect(await list.settle([reply(2)], true)).toMatchObject({ changed: [], failed: 1 });
		expect(list.items[0].to_reply).toBe(true);
	});

	it('says that the earlier mails could not be taken back', async () => {
		const { deps, list } = setup();
		deps.fetchPage.mockResolvedValue(some(mail(2)));
		await list.open(() => ({}));
		deps.settle.mockResolvedValueOnce([2]).mockResolvedValueOnce(null);
		const back = await list.settle([reply(2)], false, Promise.resolve([2, 1]));
		expect(back).toMatchObject({ changed: [2], failed: 1 });
		deps.settle.mockResolvedValueOnce([2]).mockRejectedValueOnce(new TypeError());
		const lost = await list.settle([reply(2)], false, Promise.resolve([2, 1]));
		expect(lost).toMatchObject({ changed: [2], failed: 1 });
	});

	it('drops a mail that leaves the inbox from those to reply, wherever they are asked for', async () => {
		const { deps, list, ids } = setup();
		const two = mail(2, { to_reply: true });
		deps.fetchPage.mockResolvedValue(some(two, mail(1, { to_reply: true })));
		await list.open(() => ({ to_reply: true }));
		void list.move([two], 'archive');
		expect(ids()).toEqual([1]);
	});

	it('is not outdated by a mute that ends the state', async () => {
		const { deps, list } = setup();
		deps.mayRefresh.mockReturnValue(false);
		deps.fetchPage.mockResolvedValue(some(mail(2, { to_reply: true })));
		await list.open(() => ({}));
		await list.mute(2, true);
		deps.fetchPage.mockResolvedValue(some(mail(2, { muted: true })));
		list.changed();
		await vi.advanceTimersByTimeAsync(CHANGES_MS);
		expect(deps.fetchPage).toHaveBeenCalledTimes(2);
		expect(list.outdated).toBe(false);
	});
});

describe('grouped by conversation', () => {
	const rows = (list: ReturnType<typeof setup>['list']) =>
		list.items.map((one) => list.mailsOf(one.id).map(({ id }) => id));

	async function opened(first: ReturnType<typeof threads>) {
		const all = setup();
		all.deps.fetchPage.mockResolvedValueOnce(first);
		await all.list.open(() => ({}));
		return all;
	}

	it('makes one row of the mails of a conversation', async () => {
		const { list, ids } = await opened(threads([[9, 5, 2], [7]], null, 12));
		expect(rows(list)).toEqual([[9, 5, 2], [7]]);
		expect(ids()).toEqual([9, 7]);
		expect(list.total).toBe(12);
		expect([9, 5, 2, 7, 1, null].map(list.rowOf)).toEqual([0, 0, 0, 1, -1, -1]);
		expect(list.mailsOf(5)).toEqual([]);
		expect(list.conversationOf(5)).toMatchObject({ id: 102, count: 5, participants: ['Ann'] });
	});

	it('knows of no conversation when it is not grouped', async () => {
		const { deps, list } = await opened(threads([[9, 5]]));
		deps.fetchPage.mockResolvedValueOnce(page([9, 5]));
		await list.open(() => ({}));
		expect(rows(list)).toEqual([[9], [5]]);
		expect(list.conversationOf(9)).toBeUndefined();
	});

	it('loses a row, and one of the total, once all its mails have left', async () => {
		const { list } = await opened(threads([[9, 5], [7], [3]], null, 12));
		const move = list.move([dated(9), dated(5)], 'trash');
		expect([rows(list), list.total]).toEqual([[[7], [3]], 11]);
		await move.ended;
		expect(list.total).toBe(11);
		await move.undo();
		expect([rows(list), list.total]).toEqual([[[9, 5], [7], [3]], 12]);
	});

	it('goes on with the next mail when the newest one leaves, at its place in time', async () => {
		const { deps, list } = await opened(threads([[9, 5], [7]]));
		const move = list.move([dated(9)], 'archive');
		// The filters say nothing of the place: an archived mail stays.
		expect(rows(list)).toEqual([[9, 5], [7]]);
		await move.ended;
		const trash = list.move([dated(9)], 'trash');
		expect([rows(list), list.total]).toEqual([[[7], [5]], 2]);
		expect(list.conversationOf(5)?.id).toBe(105);
		await trash.ended;
		// The server lists them the same way: nothing is out of date.
		deps.mayRefresh.mockReturnValue(false);
		deps.fetchPage.mockResolvedValueOnce(threads([[7], [5]], null, 2, 4));
		list.changed();
		await vi.advanceTimersByTimeAsync(CHANGES_MS);
		expect(list.outdated).toBe(false);
		// What it says of the conversations is taken without a word.
		expect(list.conversationOf(5)?.count).toBe(4);
	});

	it('expects on a later page a conversation whose newest mail has left', async () => {
		const { deps, list } = await opened(threads([[9, 2], [7], [6]], 'after-6', 5));
		deps.mayRefresh.mockReturnValue(false);
		await list.move([dated(9)], 'trash').ended;
		expect(rows(list)).toEqual([[7], [6], [2]]);
		deps.fetchPage.mockResolvedValueOnce(threads([[7], [6], [4, 3]], 'after-4', 5));
		list.changed();
		await vi.advanceTimersByTimeAsync(CHANGES_MS);
		expect(list.outdated).toBe(false);
		// Another one, among those of this page, is a change.
		deps.fetchPage.mockResolvedValueOnce(threads([[8], [7], [6]], 'after-6', 5));
		list.changed();
		await vi.advanceTimersByTimeAsync(CHANGES_MS);
		expect(list.outdated).toBe(true);
	});

	it('counts once a row that leaves mail by mail', async () => {
		const all = setup();
		all.deps.fetchPage.mockResolvedValueOnce(threads([[9, 5], [7]], 'after-7', 60));
		await all.list.open(() => ({ hide_spam: true, location: ['inbox'] }));
		await all.list.move([dated(9)], 'archive').ended;
		expect(all.list.total).toBe(60);
		// The server still counts the conversation, by its other mail.
		all.deps.fetchPage.mockResolvedValueOnce(threads([[3]], 'after-3', 60));
		await all.list.more();
		expect(all.list.total).toBe(60);
		await all.list.correct(5, { tag: 'spam' }, () => Promise.resolve({}));
		expect([rows(all.list), all.list.total]).toEqual([[[7], [3]], 59]);
	});

	it('does not count twice a row that left before the total came', async () => {
		const { deps, list } = await opened(threads([[9, 5], [7]], 'after-7', 60));
		await list.move([dated(9), dated(5)], 'trash').ended;
		expect(list.total).toBe(59);
		deps.fetchPage.mockResolvedValueOnce(threads([[3]], 'after-3', 59));
		await list.more();
		expect(list.total).toBe(59);
	});

	it('is out of date when a mail joins one of its conversations', async () => {
		const { deps, list } = await opened(threads([[9, 5], [7]]));
		deps.mayRefresh.mockReturnValue(false);
		deps.fetchPage.mockResolvedValueOnce(threads([[10, 9, 5], [7]]));
		list.changed();
		await vi.advanceTimersByTimeAsync(CHANGES_MS);
		expect(list.outdated).toBe(true);
	});

	it('takes a row out of the total only when no mail of it passes any more', async () => {
		const all = setup();
		all.deps.fetchPage.mockResolvedValueOnce(threads([[9, 5], [7]], null, 12));
		await all.list.open(() => ({ unread: true }));
		await all.list.mark([9], true);
		expect([rows(all.list), all.list.total]).toEqual([[[7], [5]], 12]);
		await all.list.mark([5], true);
		expect([rows(all.list), all.list.total]).toEqual([[[7]], 11]);
	});

	it('counts by conversation what a page on its way did not know', async () => {
		const all = await opened(threads([[9, 5], [7]], null, 2));
		const slow = deferred<ReturnType<typeof threads>>();
		all.deps.fetchPage.mockReturnValueOnce(slow.promise);
		const reading = all.list.open(() => ({ unread: true }));
		await all.list.mark([9, 5], true);
		slow.resolve(threads([[9, 5], [7]], null, 2));
		await reading;
		expect([rows(all.list), all.list.total]).toEqual([[[7]], 1]);
	});

	it('joins the mails of the next page to the row of their conversation', async () => {
		const { deps, list } = await opened(threads([[9, 8], [7]], 'after-7', 3));
		const again = threads([[8, 4], [3]], null, 3);
		again.items[0].id = 108;
		deps.fetchPage.mockResolvedValueOnce(again);
		await list.more();
		expect(rows(list)).toEqual([[9, 8, 4], [7], [3]]);
	});

	it('keeps the open mail in its row when the filters no longer choose it', async () => {
		const { deps, list } = await opened(threads([[9, 5], [7]]));
		list.hold(9);
		const next = threads([[7], [5]]);
		next.items[1].id = 105;
		next.items[1].count = 6;
		deps.fetchPage.mockResolvedValueOnce(next);
		await list.refresh();
		expect(rows(list)).toEqual([[9, 5], [7]]);
		expect(list.conversationOf(9)?.count).toBe(6);
		list.hold(null);
		expect(rows(list)).toEqual([[7], [5]]);
	});
});

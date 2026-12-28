import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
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
	gone: false,
	summary: null,
	preview: '',
	...over
});
const page = (ids: number[], next: string | null = null, total = ids.length) => ({
	items: ids.map((id) => mail(id)),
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
		expect(list.choice(7, since)).toBeUndefined();
		// A mail the list does not show counts too.
		const marked = list.mark([7], true);
		expect(list.choice(7, since)).toBe(true);
		expect(list.choice(7, list.stamp())).toBe(true);
		put.resolve(true);
		await marked;
		expect(list.choice(7, since)).toBe(true);
		// Asked after the mailbox took it: the server knows.
		expect(list.choice(7, list.stamp())).toBeUndefined();
	});

	it('forget what the mailbox refused', async () => {
		const { deps, list } = setup();
		deps.markOne.mockResolvedValueOnce(false);
		const since = list.stamp();
		await list.mark([7], true);
		expect(list.choice(7, since)).toBeUndefined();
	});
});

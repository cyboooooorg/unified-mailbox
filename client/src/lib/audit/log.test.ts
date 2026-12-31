import { describe, expect, it, vi } from 'vitest';
import type { AuditQuery } from './address';
import { createAuditLog, type AuditEntry, type FetchPage } from './log.svelte';

const entry = (id: number): AuditEntry => ({
	id,
	at: '2026-01-05T09:00:00Z',
	actor: { kind: 'device', id: '1', label: 'Laptop', detail: null },
	resource: { kind: 'tag', id: 'work', label: 'Work' },
	account_id: null,
	action: 'updated',
	changes: null,
	details: null
});

const page = (ids: number[], next_before: number | null = null) => ({
	items: ids.map(entry),
	next_before
});

/** An answer the test gives when it wants. */
function later<T>() {
	let resolve!: (value: T) => void;
	const promise = new Promise<T>((done) => (resolve = done));
	return { promise, resolve };
}

type Page = ReturnType<typeof page> | null;

function setup() {
	const fetchPage = vi.fn<FetchPage>().mockResolvedValue(page([3, 2], 2));
	const log = createAuditLog(fetchPage);
	const ids = () => log.items.map(({ id }) => id);
	return { log, fetchPage, ids };
}

const query: AuditQuery = { actor: 'device', limit: 50 };

describe('the pages of the log', () => {
	it('reads the next page before the last entry, after those shown', async () => {
		const { log, fetchPage, ids } = setup();
		await log.open(query);
		expect(log.hasMore).toBe(true);
		fetchPage.mockResolvedValue(page([1]));
		await log.more();
		expect(fetchPage).toHaveBeenLastCalledWith({ ...query, before: 2 });
		expect(ids()).toEqual([3, 2, 1]);
		expect(log.hasMore).toBe(false);
	});

	it.each([
		['refused', () => Promise.resolve(null)],
		['thrown', () => Promise.reject(new Error('offline'))]
	])('keeps what is shown when a page is %s, and offers again', async (_, answer) => {
		const { log, fetchPage, ids } = setup();
		await log.open(query);
		fetchPage.mockImplementationOnce(answer);
		await log.more();
		expect([log.moreFailed, log.loadingMore, ids()]).toEqual([true, false, [3, 2]]);
		fetchPage.mockResolvedValue(page([1]));
		await log.more();
		expect([log.moreFailed, ids()]).toEqual([false, [3, 2, 1]]);
	});

	it('says that the first page failed, and reads it again', async () => {
		const { log, fetchPage, ids } = setup();
		fetchPage.mockResolvedValueOnce(null);
		await log.open(query);
		expect([log.failed, log.loaded, log.loading]).toEqual([true, false, false]);
		await log.retry();
		expect([log.failed, log.loaded, ids()]).toEqual([false, true, [3, 2]]);
	});

	it('drops the late answer of a former filter', async () => {
		const { log, fetchPage, ids } = setup();
		const slow = later<Page>();
		fetchPage.mockReturnValueOnce(slow.promise);
		const first = log.open(query);
		fetchPage.mockResolvedValue(page([9]));
		await log.open({ actor: 'claude' });
		slow.resolve(page([1]));
		await first;
		expect(ids()).toEqual([9]);
	});

	it('drops the late next page of a former filter', async () => {
		const { log, fetchPage, ids } = setup();
		await log.open(query);
		const slow = later<Page>();
		fetchPage.mockReturnValueOnce(slow.promise);
		const more = log.more();
		fetchPage.mockResolvedValue(page([9]));
		await log.open({ actor: 'claude' });
		slow.resolve(page([1]));
		await more;
		expect([ids(), log.loadingMore]).toEqual([[9], false]);
	});

	it('puts the entries not shown yet on top, and keeps the pages', async () => {
		const { log, fetchPage, ids } = setup();
		await log.open(query);
		fetchPage.mockResolvedValue(page([5, 4, 3], 3));
		await log.refresh();
		expect(ids()).toEqual([5, 4, 3, 2]);
		expect(fetchPage).toHaveBeenLastCalledWith(query);
		// The cursor of the list, not that of the page read again.
		fetchPage.mockResolvedValue(page([1]));
		await log.more();
		expect(fetchPage).toHaveBeenLastCalledWith({ ...query, before: 2 });
	});

	it('starts again when the page read does not meet the list', async () => {
		const { log, fetchPage, ids } = setup();
		await log.open(query);
		const slow = later<Page>();
		fetchPage.mockReturnValueOnce(slow.promise);
		const more = log.more();
		fetchPage.mockResolvedValue(page([80, 79], 79));
		await log.refresh();
		slow.resolve(page([1]));
		await more;
		expect([ids(), log.loadingMore]).toEqual([[80, 79], false]);
		await log.more();
		expect(fetchPage).toHaveBeenLastCalledWith({ ...query, before: 79 });
	});

	it('takes the first entries of an empty log', async () => {
		const { log, fetchPage, ids } = setup();
		fetchPage.mockResolvedValue(page([]));
		await log.open(query);
		fetchPage.mockResolvedValue(page([1]));
		await log.refresh();
		expect(ids()).toEqual([1]);
	});

	it('keeps what is shown when the new entries cannot be read', async () => {
		const { log, fetchPage, ids } = setup();
		await log.open(query);
		fetchPage.mockResolvedValue(null);
		await log.refresh();
		expect([ids(), log.failed]).toEqual([[3, 2], false]);
	});

	it('drops the older of two reads of the newest page', async () => {
		const { log, fetchPage, ids } = setup();
		await log.open(query);
		const slow = later<Page>();
		fetchPage.mockReturnValueOnce(slow.promise);
		const first = log.refresh();
		fetchPage.mockResolvedValue(page([5, 4, 3]));
		await log.refresh();
		slow.resolve(page([4, 3]));
		await first;
		expect(ids()).toEqual([5, 4, 3, 2]);
	});

	it('reads again after the first page when the log grew meanwhile', async () => {
		const { log, fetchPage, ids } = setup();
		const slow = later<Page>();
		fetchPage.mockReturnValueOnce(slow.promise);
		const first = log.open(query);
		await log.refresh();
		fetchPage.mockResolvedValue(page([4, 3]));
		slow.resolve(page([3, 2]));
		await first;
		expect(ids()).toEqual([4, 3, 2]);
		expect(fetchPage).toHaveBeenCalledTimes(2);
	});

	it('drops a read of the newest page answered after a change of filter', async () => {
		const { log, fetchPage, ids } = setup();
		await log.open(query);
		const slow = later<Page>();
		fetchPage.mockReturnValueOnce(slow.promise);
		const refresh = log.refresh();
		fetchPage.mockResolvedValue(page([2]));
		await log.open({ actor: 'claude' });
		slow.resolve(page([8, 3]));
		await refresh;
		expect(ids()).toEqual([2]);
	});

	it('reads again on an event after the first page failed', async () => {
		const { log, fetchPage, ids } = setup();
		fetchPage.mockResolvedValueOnce(null);
		await log.open(query);
		await log.refresh();
		expect([log.failed, log.loaded, ids()]).toEqual([false, true, [3, 2]]);
	});

	it('keeps the list when the newest page comes back empty', async () => {
		const { log, fetchPage, ids } = setup();
		await log.open(query);
		fetchPage.mockResolvedValue(page([]));
		await log.refresh();
		expect([ids(), log.hasMore]).toEqual([[3, 2], true]);
	});

	it.each(['open', 'restart'])('forgets the failure of a next page on %s', async (what) => {
		const { log, fetchPage } = setup();
		await log.open(query);
		fetchPage.mockResolvedValueOnce(null);
		await log.more();
		expect(log.moreFailed).toBe(true);
		if (what === 'open') {
			const slow = later<Page>();
			fetchPage.mockReturnValueOnce(slow.promise);
			void log.open({ actor: 'claude' });
		} else {
			fetchPage.mockResolvedValue(page([80], 80));
			await log.refresh();
		}
		expect(log.moreFailed).toBe(false);
	});

	it('asks once for a next page pressed twice', async () => {
		const { log, fetchPage, ids } = setup();
		await log.open(query);
		fetchPage.mockResolvedValue(page([1]));
		await Promise.all([log.more(), log.more()]);
		expect(fetchPage).toHaveBeenCalledTimes(2);
		expect(ids()).toEqual([3, 2, 1]);
	});
});

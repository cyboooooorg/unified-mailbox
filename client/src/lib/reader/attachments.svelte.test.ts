import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import {
	createAttachments,
	type Attachment,
	type AttachmentList,
	type AttachmentsDeps
} from './attachments.svelte';

const file = (over: Partial<Attachment> = {}): Attachment => ({
	id: '1',
	name: 'invented.pdf',
	size: 11,
	warning: null,
	download: 'yes',
	in_text: false,
	...over
});
const list = (...files: Attachment[]): AttachmentList => ({ files, complete: true });

/** A promise and what settles it. */
function later<T>() {
	let settle!: (value: T) => void;
	const promise = new Promise<T>((resolve) => (settle = resolve));
	return { promise, settle };
}
const settled = () => vi.advanceTimersByTimeAsync(0);

const fetchList = vi.fn<AttachmentsDeps['fetchList']>();
const prepare = vi.fn<AttachmentsDeps['prepare']>();
const save = vi.fn<AttachmentsDeps['save']>();
const make = () => createAttachments({ fetchList, prepare, save });

beforeEach(() => {
	vi.useFakeTimers();
	for (const one of [fetchList, prepare, save]) one.mockReset();
	fetchList.mockResolvedValue(list(file()));
	prepare.mockResolvedValue({ url: '/invented' });
});
afterEach(() => vi.useRealTimers());

describe('the list', () => {
	it('is asked for at once for the first mail, and once', async () => {
		const attachments = make();
		attachments.follow(1, true);
		attachments.follow(1, true);
		expect(fetchList.mock.calls).toEqual([[1]]);
		await settled();
		expect(attachments.files).toEqual([file()]);
	});

	it('waits for the server to know the mail', async () => {
		const attachments = make();
		attachments.follow(1, null);
		await vi.advanceTimersByTimeAsync(1000);
		expect(fetchList).not.toHaveBeenCalled();
		attachments.follow(1, true);
		expect(fetchList.mock.calls).toEqual([[1]]);
	});

	it('reads no mailbox for the mails passed over, whose facts come one by one', async () => {
		const attachments = make();
		attachments.follow(1, true);
		attachments.follow(2, null);
		await vi.advanceTimersByTimeAsync(100);
		attachments.follow(2, true);
		await vi.advanceTimersByTimeAsync(199);
		attachments.follow(3, null);
		await vi.advanceTimersByTimeAsync(100);
		attachments.follow(3, true);
		await vi.advanceTimersByTimeAsync(199);
		expect(fetchList.mock.calls).toEqual([[1]]);
		await vi.advanceTimersByTimeAsync(1);
		expect(fetchList.mock.calls).toEqual([[1], [3]]);
	});

	it('of a mail left for another is dropped', async () => {
		const first = later<AttachmentList>();
		fetchList.mockReturnValueOnce(first.promise);
		const attachments = make();
		attachments.follow(1, true);
		attachments.follow(2, null);
		first.settle(list(file()));
		await settled();
		expect(attachments.files).toEqual([]);
	});

	it('says when files may be missing, for its mail only', async () => {
		fetchList.mockResolvedValueOnce({ files: [file()], complete: false });
		const attachments = make();
		expect(attachments.complete).toBe(true);
		attachments.follow(1, true);
		await settled();
		expect(attachments.complete).toBe(false);
		attachments.follow(2, null);
		expect(attachments.complete).toBe(true);
	});

	it('leaves with a mail that its mailbox lost', async () => {
		const attachments = make();
		attachments.follow(1, true);
		await settled();
		attachments.follow(1, null);
		expect(attachments.files).toEqual([]);
	});

	it('of a mail closed since is dropped', async () => {
		const first = later<AttachmentList>();
		fetchList.mockReturnValueOnce(first.promise);
		const attachments = make();
		attachments.follow(1, true);
		attachments.follow(null, null);
		first.settle(list(file()));
		await settled();
		expect(attachments.files).toEqual([]);
	});

	it('is asked for again when the mail turns dangerous, and stays meanwhile', async () => {
		const attachments = make();
		attachments.follow(1, true);
		await settled();
		fetchList.mockResolvedValue(list(file({ warning: 'dangerous_mail' })));
		attachments.follow(1, false);
		expect(attachments.files).toEqual([file()]);
		await settled();
		expect(attachments.files[0].warning).toBe('dangerous_mail');
	});

	it.each([
		['too_large', 'too_large'],
		['missing', 'missing'],
		[null, 'failed']
	] as const)('tells a failure: %s', async (answer, failure) => {
		fetchList.mockResolvedValue(answer);
		const attachments = make();
		attachments.follow(1, true);
		await settled();
		expect(attachments.failure).toBe(failure);
	});

	it('is asked for again on request, after a failure only', async () => {
		fetchList.mockRejectedValueOnce(new Error('offline'));
		const attachments = make();
		attachments.follow(1, true);
		await settled();
		expect(attachments.failure).toBe('failed');
		void attachments.retry();
		void attachments.retry();
		expect([attachments.failure, attachments.retrying]).toEqual(['failed', true]);
		await settled();
		expect(attachments.retrying).toBe(false);
		expect([attachments.failure, attachments.files]).toEqual([null, [file()]]);
		void attachments.retry();
		expect(fetchList).toHaveBeenCalledTimes(2);
	});
});

describe('a download', () => {
	async function opened() {
		const attachments = make();
		attachments.follow(1, true);
		await settled();
		return attachments;
	}

	it('is prepared, then handed to the browser', async () => {
		const link = later<{ url: string }>();
		prepare.mockReturnValue(link.promise);
		const attachments = await opened();
		const end = attachments.download('1', false);
		expect(attachments.preparing('1')).toBe(true);
		// A second press asks nothing more.
		await expect(attachments.download('1', false)).resolves.toBeNull();
		expect(prepare.mock.calls).toEqual([[1, '1', false]]);
		link.settle({ url: '/invented' });
		await expect(end).resolves.toBeNull();
		expect(save.mock.calls).toEqual([['/invented']]);
		expect(attachments.preparing('1')).toBe(false);
	});

	it('says why it failed, and can be asked for again', async () => {
		prepare.mockResolvedValueOnce({ error: 'An invented reason.' });
		const attachments = await opened();
		await expect(attachments.download('1', false)).resolves.toEqual({
			error: 'An invented reason.'
		});
		expect(save).not.toHaveBeenCalled();
		await attachments.download('1', false);
		expect(save).toHaveBeenCalledOnce();
	});

	it('that the server wants confirmed gets a warning', async () => {
		prepare.mockResolvedValueOnce('confirm');
		const attachments = await opened();
		await expect(attachments.download('1', false)).resolves.toBe('confirm');
		expect(attachments.files[0].warning).toBe('dangerous_mail');
		expect(attachments.preparing('1')).toBe(false);
	});

	it('is not saved when the mail turned dangerous meanwhile: it is asked about', async () => {
		const link = later<{ url: string }>();
		prepare.mockReturnValue(link.promise);
		const attachments = await opened();
		const end = attachments.download('1', true);
		fetchList.mockResolvedValue(list(file({ warning: 'dangerous_mail' })));
		attachments.follow(1, false);
		link.settle({ url: '/invented' });
		await expect(end).resolves.toBe('confirm');
		expect(save).not.toHaveBeenCalled();
		expect(attachments.files[0].warning).toBe('dangerous_mail');
	});

	it('of another mail than the one on screen is not saved', async () => {
		const link = later<{ url: string }>();
		prepare.mockReturnValue(link.promise);
		const attachments = await opened();
		const end = attachments.download('1', false);
		attachments.follow(2, true);
		expect(attachments.preparing('1')).toBe(false);
		link.settle({ url: '/invented' });
		await expect(end).resolves.toBeNull();
		expect(save).not.toHaveBeenCalled();
	});
});

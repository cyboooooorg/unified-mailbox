import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { createAttachments, type Attachment, type AttachmentsDeps } from './attachments.svelte';

const file = (over: Partial<Attachment> = {}): Attachment => ({
	id: '1',
	name: 'invented.pdf',
	size: 11,
	warning: null,
	download: 'yes',
	...over
});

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
const mail = (id: number, formatted = true) => ({ id, formatted });

beforeEach(() => {
	vi.useFakeTimers();
	for (const one of [fetchList, prepare, save]) one.mockReset();
	fetchList.mockResolvedValue([file()]);
	prepare.mockResolvedValue({ url: '/invented' });
});
afterEach(() => vi.useRealTimers());

describe('the list', () => {
	it('is asked for at once for the first mail, and once', async () => {
		const attachments = make();
		attachments.follow(mail(1));
		attachments.follow(mail(1));
		expect(fetchList.mock.calls).toEqual([[1]]);
		await settled();
		expect(attachments.files).toEqual([file()]);
	});

	it('reads no mailbox for the mails passed over', async () => {
		const attachments = make();
		attachments.follow(mail(1));
		attachments.follow(mail(2));
		await vi.advanceTimersByTimeAsync(299);
		attachments.follow(mail(3));
		await vi.advanceTimersByTimeAsync(299);
		expect(fetchList.mock.calls).toEqual([[1]]);
		await vi.advanceTimersByTimeAsync(1);
		expect(fetchList.mock.calls).toEqual([[1], [3]]);
	});

	it('of a mail closed since is dropped', async () => {
		const first = later<Attachment[]>();
		fetchList.mockReturnValueOnce(first.promise);
		const attachments = make();
		attachments.follow(mail(1));
		attachments.follow(null);
		first.settle([file()]);
		await settled();
		expect(attachments.files).toEqual([]);
	});

	it('is asked for again when the mail turns dangerous, and stays meanwhile', async () => {
		const attachments = make();
		attachments.follow(mail(1));
		await settled();
		fetchList.mockResolvedValue([file({ warning: 'dangerous_mail' })]);
		attachments.follow(mail(1, false));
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
		attachments.follow(mail(1));
		await settled();
		expect(attachments.failure).toBe(failure);
	});

	it('is asked for again on request, after a failure only', async () => {
		fetchList.mockRejectedValueOnce(new Error('offline'));
		const attachments = make();
		attachments.follow(mail(1));
		await settled();
		expect(attachments.failure).toBe('failed');
		attachments.retry();
		attachments.retry();
		await settled();
		expect([attachments.failure, attachments.files]).toEqual([null, [file()]]);
		attachments.retry();
		expect(fetchList).toHaveBeenCalledTimes(2);
	});
});

describe('a download', () => {
	async function opened() {
		const attachments = make();
		attachments.follow(mail(1));
		await settled();
		return attachments;
	}

	it('is prepared, then handed to the browser', async () => {
		const link = later<{ url: string }>();
		prepare.mockReturnValue(link.promise);
		const attachments = await opened();
		const end = attachments.download(file(), false);
		expect(attachments.preparing('1')).toBe(true);
		// A second press asks nothing more.
		await expect(attachments.download(file(), false)).resolves.toBeNull();
		expect(prepare.mock.calls).toEqual([[1, '1', false]]);
		link.settle({ url: '/invented' });
		await expect(end).resolves.toBeNull();
		expect(save.mock.calls).toEqual([['/invented']]);
		expect(attachments.preparing('1')).toBe(false);
	});

	it('says why it failed, and can be asked for again', async () => {
		prepare.mockResolvedValueOnce({ error: 'An invented reason.' });
		const attachments = await opened();
		await expect(attachments.download(file(), false)).resolves.toEqual({
			error: 'An invented reason.'
		});
		expect(save).not.toHaveBeenCalled();
		await attachments.download(file(), false);
		expect(save).toHaveBeenCalledOnce();
	});

	it('that the server wants confirmed gets a warning', async () => {
		prepare.mockResolvedValueOnce('confirm');
		const attachments = await opened();
		await expect(attachments.download(file(), false)).resolves.toBe('confirm');
		expect(attachments.files[0].warning).toBe('dangerous_mail');
		expect(attachments.preparing('1')).toBe(false);
	});

	it('of another mail than the one on screen is not saved', async () => {
		const link = later<{ url: string }>();
		prepare.mockReturnValue(link.promise);
		const attachments = await opened();
		const end = attachments.download(file(), false);
		attachments.follow(mail(2));
		expect(attachments.preparing('1')).toBe(false);
		link.settle({ url: '/invented' });
		await expect(end).resolves.toBeNull();
		expect(save).not.toHaveBeenCalled();
	});
});

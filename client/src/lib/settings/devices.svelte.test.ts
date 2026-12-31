import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { userEvent } from 'vitest/browser';
import { render } from 'vitest-browser-svelte';
import type { components } from '../api/schema';
import { formatTime } from '../i18n/format';
import { locale } from '../i18n/locale.svelte';
import { messages } from '../ui';
import DevicesSection from './DevicesSection.svelte';

type Device = components['schemas']['DeviceDto'];

const mocks = vi.hoisted(() => ({ post: vi.fn(), del: vi.fn(), signOut: vi.fn() }));
vi.mock('../api/app', () => ({ api: { POST: mocks.post, DELETE: mocks.del } }));
vi.mock('../auth/session.svelte', () => ({ session: { signOut: mocks.signOut } }));

const device = (id: number, name: string, over: Partial<Device> = {}): Device => ({
	id,
	name,
	created_at: '2026-01-05T09:00:00Z',
	last_seen_at: new Date(Date.now() - 3 * 60_000).toISOString(),
	current: false,
	...over
});

const phone = device(1, 'Phone', { last_seen_at: null });
const laptop = device(2, 'Laptop', { current: true });
const tablet = device(3, 'Tablet');
const all = [phone, laptop, tablet];

/** An answer the test gives when it wants. */
function later<T>() {
	let resolve!: (value: T) => void;
	const promise = new Promise<T>((done) => (resolve = done));
	return { promise, resolve };
}

const done = { response: new Response(null, { status: 204 }) };
const refused = (status: number, code: string) => ({
	error: { error: { code, message: 'invented' } },
	response: new Response(null, { status })
});
const code = (value: string, lasts = 10 * 60_000) => ({
	data: { code: value, expires_at: new Date(Date.now() + lasts).toISOString() }
});

beforeEach(() => {
	locale.set('en');
	messages.hide();
	mocks.signOut.mockReset();
	mocks.del.mockReset().mockResolvedValue(done);
	mocks.post.mockReset().mockImplementation(() => Promise.resolve(code('ABCD-1234')));
});
afterEach(() => {
	vi.useRealTimers();
	vi.restoreAllMocks();
});

async function open(data: Device[] | null = all, failed = false) {
	const onrevoked = vi.fn();
	const screen = await render(DevicesSection, { devices: { data, failed }, onrevoked });
	const button = (name: string | RegExp) =>
		screen.getByRole('button', { name, exact: typeof name === 'string' });
	return {
		screen,
		onrevoked,
		button,
		dialog: screen.getByRole('dialog'),
		row: (at: number) => screen.getByRole('listitem').nth(at),
		revoke: (name: string) => button(`Revoke \u2068${name}\u2069`),
		confirm: button('Revoke'),
		cancel: button('Cancel'),
		close: button('Close'),
		pair: button('Pair a device'),
		again: button('New code'),
		list: (next: Device[]) => screen.rerender({ devices: { data: next, failed: false }, onrevoked })
	};
}

describe('the list', () => {
	it('shows the current device first, then the others in the order of the server', async () => {
		const { row, screen } = await open();
		await expect.element(row(0)).toMatchTextContent('Laptop');
		await expect.element(row(0)).toMatchTextContent('This device');
		await expect.element(row(0)).toMatchTextContent('Seen 3 minutes ago');
		await expect.element(row(1)).toMatchTextContent('Phone');
		await expect.element(row(1)).toMatchTextContent('Never seen');
		await expect.element(row(1)).not.toMatchTextContent('This device');
		await expect.element(row(2)).toMatchTextContent('Tablet');
		expect(screen.getByRole('listitem').elements()).toHaveLength(3);
	});

	it('shows names without bidirectional marks, and isolated', async () => {
		const { row, revoke, screen } = await open([device(1, '\u202eenohP\u202c')]);
		await expect.element(row(0).getByText('enohP', { exact: true })).toBeVisible();
		expect(screen.container.querySelector('bdi')?.textContent).toBe('enohP');
		await revoke('enohP').click();
		await expect
			.element(screen.getByRole('dialog', { name: 'Revoke \u2068enohP\u2069?' }))
			.toBeVisible();
	});

	it('ages the time it was last seen', async () => {
		vi.useFakeTimers({ toFake: ['setInterval', 'clearInterval', 'Date'] });
		const { row } = await open([device(1, 'Phone')]);
		await expect.element(row(0)).toMatchTextContent('Seen 3 minutes ago');
		vi.advanceTimersByTime(60_000);
		await expect.element(row(0)).toMatchTextContent('Seen 4 minutes ago');
	});

	it('says that it is loading, and offers no pairing yet', async () => {
		const { screen, pair } = await open(null);
		await expect.element(screen.getByText('Loading…')).toBeVisible();
		await expect.element(pair).not.toBeInTheDocument();
	});

	it('says that the server cannot be reached, and keeps what it had', async () => {
		const { screen, row } = await open(all, true);
		await expect.element(screen.getByText('Server unreachable')).toBeVisible();
		await expect.element(row(0)).toMatchTextContent('Laptop');
	});
});

describe('revoking', () => {
	it('asks first, with the focus on Cancel', async () => {
		const { revoke, dialog, cancel } = await open();
		await revoke('Phone').click();
		await expect
			.element(dialog)
			.toMatchTextContent('It loses its access at once. To come back, it must be paired again.');
		await expect.element(dialog).not.toMatchTextContent('the only device left');
		await expect.element(cancel).toHaveFocus();
		await cancel.click();
		await expect.element(dialog).not.toBeInTheDocument();
		await revoke('Phone').click();
		await userEvent.keyboard('{Escape}');
		await expect.element(dialog).not.toBeInTheDocument();
		expect(mocks.del).not.toHaveBeenCalled();
	});

	it('revokes another device, says so and loads the list again', async () => {
		const { revoke, confirm, dialog, onrevoked } = await open();
		await revoke('Phone').click();
		await confirm.click();
		await expect.element(dialog).not.toBeInTheDocument();
		expect(mocks.del.mock.calls).toEqual([
			['/api/v1/devices/{id}', { params: { path: { id: 1 } } }]
		]);
		expect(messages.current?.text).toBe('\u2068Phone\u2069 was revoked.');
		expect(onrevoked).toHaveBeenCalledOnce();
		expect(mocks.signOut).not.toHaveBeenCalled();
	});

	it('signs out at once after revoking the current device', async () => {
		const { revoke, confirm, dialog } = await open();
		await revoke('Laptop').click();
		await expect
			.element(dialog)
			.toMatchTextContent(
				'This browser loses its access at once and goes back to the pairing page. To come back, it needs a code.'
			);
		await expect.element(dialog).not.toMatchTextContent('the only device left');
		expect(mocks.signOut).not.toHaveBeenCalled();
		await confirm.click();
		await vi.waitFor(() => expect(mocks.signOut).toHaveBeenCalledOnce());
		expect(messages.current?.text).toBe('\u2068Laptop\u2069 was revoked.');
	});

	it('says where the next code comes from when it is the only device left', async () => {
		const { revoke, dialog } = await open([laptop]);
		await revoke('Laptop').click();
		await expect
			.element(dialog)
			.toMatchTextContent(
				'It is the only device left: the next code can only be made on the server, with unified-mailbox pair-code.'
			);
	});

	it('takes a 404 as done by another device', async () => {
		mocks.del.mockResolvedValue(refused(404, 'not_found'));
		const { revoke, confirm, dialog, onrevoked } = await open();
		await revoke('Phone').click();
		await confirm.click();
		await expect.element(dialog).not.toBeInTheDocument();
		expect(messages.current?.text).toBe('\u2068Phone\u2069 was revoked.');
		expect(onrevoked).toHaveBeenCalledOnce();
	});

	it.each([
		[
			'a refusal',
			() => Promise.resolve(refused(500, 'invalid_request')),
			'The request is invalid.'
		],
		['no answer', () => Promise.reject(new TypeError('offline')), 'Something went wrong.']
	])('says %s in the dialog, which can try again', async (_, answer, text) => {
		mocks.del.mockImplementationOnce(answer);
		const { revoke, confirm, dialog, onrevoked } = await open();
		await revoke('Phone').click();
		await confirm.click();
		await expect.element(dialog.getByRole('alert')).toMatchTextContent(text);
		expect(onrevoked).not.toHaveBeenCalled();
		await confirm.click();
		await expect.element(dialog).not.toBeInTheDocument();
		expect(onrevoked).toHaveBeenCalledOnce();
	});

	it('sends one request at a time, and says a late failure under the list', async () => {
		const answer = later<object>();
		mocks.del.mockReturnValueOnce(answer.promise);
		const { revoke, confirm, cancel, dialog, screen } = await open();
		await revoke('Phone').click();
		await confirm.click();
		await expect.element(confirm).toBeDisabled();
		await cancel.click();
		await expect.element(dialog).not.toBeInTheDocument();
		answer.resolve(refused(500, 'invalid_request'));
		await expect.element(screen.getByRole('alert')).toMatchTextContent('The request is invalid.');
		expect(mocks.del).toHaveBeenCalledOnce();
		// The next try starts without the failure of the last one.
		await revoke('Phone').click();
		await cancel.click();
		await expect.element(screen.getByRole('alert')).not.toBeInTheDocument();
	});

	it.each(['Phone', 'Tablet'])(
		'does not give the failure of a former dialog to the one of %s',
		async (name) => {
			const answer = later<object>();
			mocks.del.mockReturnValueOnce(answer.promise);
			const { revoke, confirm, cancel, dialog, screen } = await open();
			await revoke('Phone').click();
			await confirm.click();
			await cancel.click();
			await revoke(name).click();
			answer.resolve(refused(500, 'invalid_request'));
			await expect.element(confirm).toBeEnabled();
			await expect.element(dialog).not.toMatchTextContent('The request is invalid.');
			await cancel.click();
			await expect.element(screen.getByRole('alert')).toMatchTextContent('The request is invalid.');
		}
	);

	it('leaves the dialog of another device open when a former revocation succeeds', async () => {
		const answer = later<object>();
		mocks.del.mockReturnValueOnce(answer.promise);
		const { revoke, confirm, cancel, dialog, onrevoked } = await open();
		await revoke('Phone').click();
		await confirm.click();
		await cancel.click();
		await revoke('Tablet').click();
		answer.resolve(done);
		await expect.element(confirm).toBeEnabled();
		expect(onrevoked).toHaveBeenCalledOnce();
		// Time for a dialog closed by mistake to leave.
		await new Promise((resolve) => setTimeout(resolve, 100));
		await expect.element(dialog).toBeVisible();
	});
});

describe('pairing', () => {
	it('shows the address, the code and until when it works', async () => {
		const answer = code('ABCD-1234');
		mocks.post.mockResolvedValue(answer);
		const { pair, dialog, close, again } = await open();
		await pair.click();
		await expect.element(dialog.getByText('ABCD-1234', { exact: true })).toBeVisible();
		await expect
			.element(dialog)
			.toMatchTextContent(`On the other device, open ${location.origin} and type this code there.`);
		await expect
			.element(dialog)
			.toMatchTextContent(`Works once, until ${formatTime(answer.data.expires_at, 'en')}.`);
		await expect.element(close).toHaveFocus();
		await expect.element(again).not.toBeInTheDocument();
		expect(mocks.post.mock.calls).toEqual([['/api/v1/devices/pairing-codes']]);
		expect(JSON.stringify({ ...localStorage, ...sessionStorage })).not.toContain('ABCD');
		expect(location.href).not.toContain('ABCD');
	});

	it('forgets the code when closed, and drops an answer that comes after', async () => {
		const former = later<object>();
		const latest = later<object>();
		mocks.post.mockReturnValueOnce(former.promise).mockReturnValueOnce(latest.promise);
		const { pair, dialog, close } = await open();
		await pair.click();
		await expect.element(dialog).toMatchTextContent('Loading…');
		await close.click();
		await expect.element(dialog).not.toBeInTheDocument();
		await pair.click();
		former.resolve(code('AAAA-1111'));
		await new Promise((resolve) => setTimeout(resolve, 50));
		await expect.element(dialog).toMatchTextContent('Loading…');
		await expect.element(dialog).not.toMatchTextContent('AAAA-1111');
		latest.resolve(code('BBBB-2222'));
		await expect.element(dialog).toMatchTextContent('BBBB-2222');
		await close.click();
		mocks.post.mockReturnValueOnce(later<object>().promise);
		await pair.click();
		await expect.element(dialog).toMatchTextContent('Loading…');
		await expect.element(dialog).not.toMatchTextContent('BBBB-2222');
	});

	it('takes the code away once expired, and makes a new one', async () => {
		mocks.post.mockResolvedValueOnce(code('AAAA-1111', 300));
		const { pair, dialog, again } = await open();
		await pair.click();
		await expect.element(dialog).toMatchTextContent('AAAA-1111');
		await expect.element(dialog).toMatchTextContent('This code has expired.');
		await expect.element(dialog).not.toMatchTextContent('AAAA-1111');
		await expect.element(dialog).not.toMatchTextContent('Works once');
		const answer = later<object>();
		mocks.post.mockReturnValueOnce(answer.promise);
		await again.click();
		await expect.element(again).toBeDisabled();
		answer.resolve(code('BBBB-2222'));
		await expect.element(dialog).toMatchTextContent('BBBB-2222');
		await expect.element(dialog).not.toMatchTextContent('This code has expired.');
		expect(mocks.post).toHaveBeenCalledTimes(2);
	});

	it('checks the clock when the page becomes visible again', async () => {
		const { pair, dialog } = await open();
		await pair.click();
		await expect.element(dialog).toMatchTextContent('ABCD-1234');
		document.dispatchEvent(new Event('visibilitychange'));
		await new Promise((resolve) => setTimeout(resolve, 50));
		await expect.element(dialog).toMatchTextContent('ABCD-1234');
		vi.spyOn(Date, 'now').mockReturnValue(new Date().getTime() + 11 * 60_000);
		document.dispatchEvent(new Event('visibilitychange'));
		await expect.element(dialog).toMatchTextContent('This code has expired.');
		await expect.element(dialog).not.toMatchTextContent('ABCD-1234');
	});

	it('forgets the expiry of a code with its dialog', async () => {
		mocks.post.mockResolvedValueOnce(code('AAAA-1111', 400));
		const { pair, dialog, close } = await open();
		await pair.click();
		await expect.element(dialog).toMatchTextContent('AAAA-1111');
		await close.click();
		await pair.click();
		await expect.element(dialog).toMatchTextContent('ABCD-1234');
		await new Promise((resolve) => setTimeout(resolve, 600));
		await expect.element(dialog).toMatchTextContent('ABCD-1234');
	});

	it.each([
		[
			'a refusal',
			() => Promise.resolve(refused(500, 'invalid_request')),
			'The request is invalid.'
		],
		['no answer', () => Promise.reject(new TypeError('offline')), 'Something went wrong.']
	])('says %s, and can ask again', async (_, answer, text) => {
		mocks.post.mockImplementationOnce(answer);
		const { pair, dialog, again } = await open();
		await pair.click();
		await expect.element(dialog.getByRole('alert')).toMatchTextContent(text);
		await again.click();
		await expect.element(dialog).toMatchTextContent('ABCD-1234');
		await expect.element(dialog.getByRole('alert')).not.toBeInTheDocument();
	});

	it('closes and names the device paired meanwhile', async () => {
		const { pair, dialog, list } = await open();
		await pair.click();
		await expect.element(dialog).toMatchTextContent('ABCD-1234');
		// A device revoked, or seen again, is not a new one.
		await list([{ ...laptop, last_seen_at: null }, tablet]);
		await new Promise((resolve) => setTimeout(resolve, 50));
		await expect.element(dialog).toBeVisible();
		expect(messages.current).toBeNull();
		await list([laptop, tablet, device(4, 'Watch')]);
		await expect.element(dialog).not.toBeInTheDocument();
		expect(messages.current?.text).toBe('\u2068Watch\u2069 was paired.');
	});

	it('gives the focus back to its button', async () => {
		const { pair, close, dialog } = await open();
		await pair.click();
		await close.click();
		await expect.element(dialog).not.toBeInTheDocument();
		await expect.element(pair).toHaveFocus();
	});
});

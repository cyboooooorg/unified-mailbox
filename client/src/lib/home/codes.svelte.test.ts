import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { render } from 'vitest-browser-svelte';
import type { components } from '../api/schema';
import type { TokenStore } from '../auth/token-store';
import { locale } from '../i18n/locale.svelte';
import { GROUP_MS } from '../status/grouped';
import { messages } from '../ui';
import '../ui/tokens.css';
import '../ui/base.css';
import Codes from './Codes.svelte';

type CodeDto = components['schemas']['CodeDto'];

const mocks = vi.hoisted(() => ({
	get: vi.fn(),
	post: vi.fn(),
	stream: {} as { onConnect(): void; onEvent(event: unknown): void }
}));
vi.mock('../api/app', () => ({ api: { GET: mocks.get, POST: mocks.post } }));
// The real hub, on a stream the test drives.
vi.mock('../events/hub.svelte', async (original) => {
	const { createEventHub } = await original<typeof import('../events/hub.svelte')>();
	const events = createEventHub((options) => {
		Object.assign(mocks.stream, options);
		return new Promise(() => {});
	});
	events.start({ tokens: {} as TokenStore, onUnauthorized: () => {} });
	return { events };
});

const NOW = new Date(2026, 0, 5, 10, 42);
const MINUTE = 60_000;
/** How far the server's clock is ahead of this one, in ms. */
let ahead: number;
let items: CodeDto[];
let failing: boolean;

const at = (minutes: number) => new Date(NOW.getTime() + ahead + minutes * MINUTE).toISOString();
const code = (value: string, over: Partial<CodeDto> = {}): CodeDto => ({
	code: value,
	account_id: 1,
	sender: 'no-reply@example.com',
	sender_name: 'Example',
	received_at: at(-1),
	expires_at: at(14),
	mail_id: 7,
	...over
});

beforeEach(() => {
	locale.set('en');
	ahead = 0;
	failing = false;
	items = [code('481516')];
	vi.useFakeTimers({
		toFake: ['Date', 'setInterval', 'clearInterval', 'setTimeout', 'clearTimeout'],
		now: NOW
	});
	mocks.get.mockReset().mockImplementation(() =>
		Promise.resolve({
			data: failing ? undefined : { items },
			response: new Response(null, {
				headers: { date: new Date(Date.now() + ahead).toUTCString() }
			})
		})
	);
	mocks.post.mockReset().mockResolvedValue({});
});
afterEach(() => {
	vi.useRealTimers();
	vi.restoreAllMocks();
});

const settle = () => vi.advanceTimersByTimeAsync(0);
async function open() {
	const screen = await render(Codes);
	await settle();
	return screen;
}
const shown = () => [...document.querySelectorAll('.code')].map((one) => one.textContent);
const spoken = () =>
	[...document.querySelectorAll('[role="status"].sr-only')].map((one) =>
		(one.textContent ?? '').replace(/[\u2068\u2069]/g, '').trim()
	);
async function tell(type: string) {
	mocks.stream.onEvent({ type });
	await settle();
}
const visibility = (state: DocumentVisibilityState) => {
	vi.spyOn(document, 'visibilityState', 'get').mockReturnValue(state);
	document.dispatchEvent(new Event('visibilitychange'));
};

describe('a code', () => {
	it('shows with its sender, the domain, the hour, and opens its mail', async () => {
		const screen = await open();
		expect(shown()).toEqual(['481516']);
		expect(document.querySelector('.code')!.closest('a')).toBeNull();
		const link = screen.getByRole('link');
		await expect.element(link).toHaveAttribute('href', '/inbox?mail=7');
		await expect.element(link).toMatchTextContent(/^Example example\.com 10:41 AM$/);
	});

	it.each([
		['481516', ['481', '516']],
		['48151623', ['4815', '1623']],
		['4815', ['4815']],
		['48151', ['48151']],
		['4815162', ['4815162']],
		['7KQ2MX', ['7KQ2MX']],
		['A1B-2C3', ['A1B-2C3']]
	])('%s is read as %o', async (value, parts) => {
		items = [code(value)];
		await open();
		const spans = [...document.querySelectorAll('.code span')];
		expect(spans.map((one) => one.textContent)).toEqual(parts);
	});

	it('has no link until its mail is in the index', async () => {
		items = [code('481516', { mail_id: null })];
		const screen = await open();
		expect(shown()).toEqual(['481516']);
		expect(screen.getByRole('link').elements()).toHaveLength(0);
		items = [code('481516')];
		await tell('codes_changed');
		await expect.element(screen.getByRole('link')).toBeVisible();
	});

	it.each([
		[null, 'no-reply@example.com', 'no-reply@example.com 10:41 AM'],
		['  ', 'no-reply@example.com', 'no-reply@example.com 10:41 AM'],
		['Bank\u202e', 'a@\u202eexample.org', 'Bank example.org 10:41 AM'],
		['<b>Bank</b>', 'a@example.org', '<b>Bank</b> example.org 10:41 AM'],
		[null, null, '(unknown sender) 10:41 AM']
	])('from %o, %o says who wrote', async (sender_name, sender, text) => {
		items = [code('481516', { sender_name, sender })];
		const screen = await open();
		await expect.element(screen.getByRole('link')).toHaveTextContent(text);
	});

	it('shows once when the same mail came twice, in the order of the server', async () => {
		items = [code('4815'), code('4815', { mail_id: 8 }), code('162342')];
		await open();
		expect(shown()).toEqual(['4815', '162342']);
	});

	it('shows twice when two accounts or two senders gave the same', async () => {
		items = [
			code('4815'),
			code('4815', { account_id: 2 }),
			code('4815', { sender: 'a@example.org' })
		];
		await open();
		expect(shown()).toEqual(['4815', '4815', '4815']);
	});
});

it('comes within a minute when the first load fails, which is not told', async () => {
	const show = vi.spyOn(messages, 'show');
	failing = true;
	await open();
	expect(document.body.textContent?.trim()).toBe('');
	failing = false;
	await vi.advanceTimersByTimeAsync(MINUTE);
	expect(shown()).toEqual(['481516']);
	expect(spoken()[0]).toBe('Code 481 516, from Example (example.com).');
	expect(show).not.toHaveBeenCalled();
});

it('shows nothing without a code, nor when the load fails', async () => {
	items = [];
	const screen = await open();
	expect(screen.getByRole('list').elements()).toHaveLength(0);
	failing = true;
	await tell('codes_changed');
	expect(document.body.textContent?.trim()).toBe('');
});

describe('the copy', () => {
	it('gives the code without a space, says so, then offers it again', async () => {
		const writeText = vi.spyOn(navigator.clipboard, 'writeText').mockResolvedValue();
		items = [code('481516'), code('4815', { sender_name: 'Other' })];
		const screen = await open();
		const button = screen.getByRole('button').first();
		await expect
			.element(button)
			.toHaveAccessibleName(/^Copy the code from .*Example.*example\.com/);
		(button.element() as HTMLElement).click();
		await settle();
		expect(writeText).toHaveBeenCalledExactlyOnceWith('481516');
		await expect.element(button).toHaveTextContent('Copied');
		await expect.element(screen.getByRole('button').nth(1)).toHaveTextContent('Copy');
		expect(spoken()[1]).toBe('The code from Example (example.com) is copied.');
		await vi.advanceTimersByTimeAsync(5000);
		await expect.element(button).toHaveTextContent('Copy');
		expect(spoken()[1]).toBe('');
	});

	it('says "Copied" for 5 seconds after the last one', async () => {
		vi.spyOn(navigator.clipboard, 'writeText').mockResolvedValue();
		const screen = await open();
		const button = screen.getByRole('button');
		const press = async () => {
			(button.element() as HTMLElement).click();
			await settle();
		};
		await press();
		await vi.advanceTimersByTimeAsync(3000);
		await press();
		await vi.advanceTimersByTimeAsync(4999);
		await expect.element(button).toHaveTextContent('Copied');
		await vi.advanceTimersByTimeAsync(1);
		await expect.element(button).toHaveTextContent('Copy');
	});

	it('names the address alone when the sender has no name', async () => {
		items = [code('481516', { sender_name: null })];
		const screen = await open();
		await expect
			.element(screen.getByRole('button'))
			.toHaveAccessibleName('Copy the code from \u2068no-reply@example.com\u2069');
	});

	it('refused, selects the code and says so', async () => {
		const writeText = vi.spyOn(navigator.clipboard, 'writeText').mockResolvedValue();
		vi.spyOn(document, 'execCommand').mockReturnValue(false);
		const show = vi.spyOn(messages, 'show');
		items = [code('4815'), code('481516')];
		const screen = await open();
		const button = screen.getByRole('button').nth(1);
		(button.element() as HTMLElement).click();
		await settle();
		await expect.element(button).toHaveTextContent('Copied');
		writeText.mockRejectedValue(new Error('invented'));
		(button.element() as HTMLElement).click();
		await settle();
		expect(getSelection()?.toString()).toBe('481516');
		expect(show).toHaveBeenCalledExactlyOnceWith(
			'The code could not be copied. It is selected: copy it by hand.'
		);
		await expect.element(button).toHaveTextContent('Copy');
	});
});

describe('the end of a code', () => {
	it('comes without a request, one code at a time', async () => {
		items = [code('4815', { expires_at: at(14) }), code('162342', { expires_at: at(2) })];
		await open();
		const asked = mocks.get.mock.calls.length;
		await vi.advanceTimersByTimeAsync(2 * MINUTE - 1);
		expect(shown()).toEqual(['4815', '162342']);
		await vi.advanceTimersByTimeAsync(1);
		expect(shown()).toEqual(['4815']);
		await vi.advanceTimersByTimeAsync(12 * MINUTE);
		expect(shown()).toEqual([]);
		expect(mocks.get.mock.calls).toHaveLength(asked);
	});

	it.each([-60, 60])('follows the clock of a server %i minutes away', async (minutes) => {
		ahead = minutes * MINUTE;
		items = [code('481516')];
		await open();
		await vi.advanceTimersByTimeAsync(14 * MINUTE - 1);
		expect(shown()).toEqual(['481516']);
		await vi.advanceTimersByTimeAsync(1);
		expect(shown()).toEqual([]);
	});

	it('keeps the focus near when it had it', async () => {
		const screen = await open();
		(screen.getByRole('button').element() as HTMLElement).focus();
		await vi.advanceTimersByTimeAsync(14 * MINUTE);
		expect(document.activeElement).not.toBe(document.body);
		expect(shown()).toEqual([]);
	});

	it('takes the focus neither from another code nor from the page', async () => {
		items = [
			code('4815'),
			code('162342', { expires_at: at(2) }),
			code('7KQ2MX', { expires_at: at(1) })
		];
		const screen = await open();
		(document.activeElement as HTMLElement | null)?.blur();
		await vi.advanceTimersByTimeAsync(MINUTE);
		expect(shown()).toEqual(['4815', '162342']);
		expect(document.activeElement).toBe(document.body);
		const button = screen.getByRole('button').first().element() as HTMLElement;
		button.focus();
		await vi.advanceTimersByTimeAsync(MINUTE);
		expect(shown()).toEqual(['4815']);
		expect(document.activeElement).toBe(button);
	});

	it('is seen on the return to the page, even when the server is away', async () => {
		await open();
		visibility('hidden');
		vi.setSystemTime(NOW.getTime() + 20 * MINUTE);
		failing = true;
		visibility('visible');
		await settle();
		expect(shown()).toEqual([]);
	});
});

describe('a code that comes while Home is open', () => {
	it('is told once, with its sender, and not those already there', async () => {
		await open();
		expect(spoken()[0]).toBe('');
		items = [code('162342', { sender_name: 'Bank', mail_id: null }), ...items];
		await tell('codes_changed');
		expect(shown()).toEqual(['162342', '481516']);
		expect(spoken()[0]).toBe('Code 162 342, from Bank (example.com).');
		// Its mail is stored: the same text, so nothing is read again.
		const region = document.querySelector('[role="status"]')!;
		const changes = vi.fn();
		new MutationObserver(changes).observe(region, {
			childList: true,
			subtree: true,
			characterData: true
		});
		items = [code('162342', { sender_name: 'Bank' }), code('481516')];
		await tell('codes_changed');
		expect(changes).not.toHaveBeenCalled();
	});

	it('withdrawn, is not told any more', async () => {
		items = [];
		await open();
		items = [code('162342')];
		await tell('codes_changed');
		expect(spoken()[0]).not.toBe('');
		items = [];
		await tell('codes_changed');
		expect(shown()).toEqual([]);
		expect(spoken()[0]).toBe('');
	});

	it('with another, is not told again when the other leaves', async () => {
		items = [];
		await open();
		items = [code('4815'), code('162342', { expires_at: at(2) })];
		await tell('codes_changed');
		const both = spoken()[0];
		expect(both).toBe(
			'Code 4815, from Example (example.com). Code 162 342, from Example (example.com).'
		);
		await vi.advanceTimersByTimeAsync(2 * MINUTE);
		expect(shown()).toEqual(['4815']);
		expect(spoken()[0]).toBe(both);
		await vi.advanceTimersByTimeAsync(12 * MINUTE);
		expect(spoken()[0]).toBe('');
	});

	it('is not told again when it comes back', async () => {
		await open();
		items = [];
		await tell('codes_changed');
		items = [code('481516')];
		await tell('codes_changed');
		expect(shown()).toEqual(['481516']);
		expect(spoken()[0]).toBe('');
	});
});

describe('the codes load again', () => {
	it.each(['mails_changed', 'sync_changed', 'accounts_changed'])(
		'on %s, once for several',
		async (type) => {
			await open();
			items = [];
			await tell(type);
			await tell(type);
			expect(shown()).toEqual(['481516']);
			await vi.advanceTimersByTimeAsync(GROUP_MS);
			expect(shown()).toEqual([]);
			expect(mocks.get).toHaveBeenCalledTimes(2);
		}
	);

	it('on a connection and on the return to the page, not on another event', async () => {
		await open();
		await tell('tags_changed');
		await vi.advanceTimersByTimeAsync(GROUP_MS);
		expect(mocks.get).toHaveBeenCalledTimes(1);
		mocks.stream.onConnect();
		await settle();
		expect(mocks.get).toHaveBeenCalledTimes(2);
		visibility('hidden');
		await settle();
		expect(mocks.get).toHaveBeenCalledTimes(2);
		visibility('visible');
		await settle();
		expect(mocks.get).toHaveBeenCalledTimes(3);
	});

	it('after a request that never ends', async () => {
		mocks.get.mockImplementationOnce(() => new Promise(() => {}));
		await open();
		await tell('codes_changed');
		expect(shown()).toEqual([]);
		await vi.advanceTimersByTimeAsync(15_000);
		expect(shown()).toEqual(['481516']);
	});

	it('within a minute after a failure, which takes nothing away', async () => {
		await open();
		failing = true;
		await tell('codes_changed');
		expect(shown()).toEqual(['481516']);
		failing = false;
		items = [code('4815')];
		await vi.advanceTimersByTimeAsync(MINUTE);
		expect(shown()).toEqual(['4815']);
	});
});

describe('the watch', () => {
	const sent = () => mocks.post.mock.calls.length;

	it('is sent at once, then every minute, until Home is left', async () => {
		const screen = await open();
		expect(mocks.post).toHaveBeenCalledExactlyOnceWith('/api/v1/sync/watch');
		await vi.advanceTimersByTimeAsync(MINUTE);
		expect(sent()).toBe(2);
		await screen.unmount();
		const asked = mocks.get.mock.calls.length;
		visibility('hidden');
		visibility('visible');
		mocks.stream.onEvent({ type: 'codes_changed' });
		await vi.advanceTimersByTimeAsync(3 * MINUTE);
		expect(sent()).toBe(2);
		expect(mocks.get.mock.calls).toHaveLength(asked);
	});

	it('does not start on a hidden page', async () => {
		visibility('hidden');
		await open();
		expect(sent()).toBe(0);
	});

	it('leaves no load behind', async () => {
		const screen = await open();
		mocks.stream.onEvent({ type: 'mails_changed' });
		await screen.unmount();
		await vi.advanceTimersByTimeAsync(GROUP_MS);
		expect(mocks.get).toHaveBeenCalledTimes(1);
	});

	it('stops while the page is hidden, and is sent on the return', async () => {
		await open();
		visibility('hidden');
		await vi.advanceTimersByTimeAsync(3.5 * MINUTE);
		expect(sent()).toBe(1);
		visibility('visible');
		expect(sent()).toBe(2);
		await vi.advanceTimersByTimeAsync(MINUTE - 1);
		expect(sent()).toBe(2);
		await vi.advanceTimersByTimeAsync(1);
		expect(sent()).toBe(3);
	});

	it('goes on after a refusal', async () => {
		mocks.post.mockRejectedValue(new Error('invented'));
		await open();
		await vi.advanceTimersByTimeAsync(MINUTE);
		expect(sent()).toBe(2);
		expect(shown()).toEqual(['481516']);
	});
});

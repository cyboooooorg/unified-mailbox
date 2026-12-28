import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { render } from 'vitest-browser-svelte';
import { GROUP_MS } from '../status/grouped';
import { locale } from '../i18n/locale.svelte';
import PageTitle from './PageTitle.svelte';
import { unread } from './unread.svelte';

const mocks = vi.hoisted(() => ({
	get: vi.fn(),
	listeners: new Set<{ onConnect(): void; onEvent(event: unknown): void }>()
}));
vi.mock('../api/app', () => ({ api: { GET: mocks.get } }));
vi.mock('../events/hub.svelte', () => ({
	events: {
		subscribe(listener: { onConnect(): void; onEvent(event: unknown): void }) {
			mocks.listeners.add(listener);
			return () => mocks.listeners.delete(listener);
		}
	}
}));

let total: number | null;
let stop: () => void;
const tell = (type: string) => mocks.listeners.forEach((one) => one.onEvent({ type }));

beforeEach(() => {
	locale.set('en');
	total = 3;
	mocks.get
		.mockReset()
		.mockImplementation(() => Promise.resolve({ data: total === null ? undefined : { total } }));
	stop = unread.start();
});
afterEach(() => stop());

it('counts the unread mails of the inbox, without the spam', async () => {
	await render(PageTitle, { title: 'Settings' });
	await vi.waitFor(() => expect(document.title).toBe('(3) Settings – Unified Mailbox'));
	expect(mocks.get.mock.calls).toEqual([
		[
			'/api/v1/mails/counts',
			{ params: { query: { location: ['inbox'], unread: true, hide_spam: true } } }
		]
	]);
});

it('shows no number at 0', async () => {
	await render(PageTitle, { title: 'Settings' });
	await vi.waitFor(() => expect(document.title).toContain('(3)'));
	total = 0;
	tell('mails_changed');
	await vi.waitFor(() => expect(document.title).toBe('Settings – Unified Mailbox'), 3000);
});

it('asks once for the changes that come together, and keeps the count when that fails', async () => {
	await vi.waitFor(() => expect(unread.count).toBe(3));
	total = null;
	tell('mails_changed');
	tell('mails_changed');
	await new Promise((done) => setTimeout(done, GROUP_MS + 300));
	expect(mocks.get).toHaveBeenCalledTimes(2);
	expect(unread.count).toBe(3);
});

it.each([
	['mails_changed', () => tell('mails_changed'), 2],
	['accounts_changed', () => tell('accounts_changed'), 2],
	['a new connection', () => mocks.listeners.forEach((one) => one.onConnect()), 2],
	['a job, which changes nothing', () => tell('job'), 1]
])('after %s, has asked the right number of times', async (_, happen, times) => {
	await vi.waitFor(() => expect(unread.count).toBe(3));
	happen();
	await new Promise((done) => setTimeout(done, GROUP_MS + 300));
	expect(mocks.get).toHaveBeenCalledTimes(times);
});

it('ignores an answer that comes after the browser is unpaired', async () => {
	await vi.waitFor(() => expect(unread.count).toBe(3));
	stop();
	let answer: (value: unknown) => void = () => {};
	mocks.get.mockImplementation(() => new Promise((done) => (answer = done)));
	stop = unread.start();
	stop();
	answer({ data: { total: 9 } });
	await new Promise((done) => setTimeout(done, 50));
	expect(unread.count).toBeNull();
});

it('forgets the count once the browser is unpaired', async () => {
	await vi.waitFor(() => expect(unread.count).toBe(3));
	stop();
	expect(unread.count).toBeNull();
	expect(mocks.listeners.size).toBe(0);
});

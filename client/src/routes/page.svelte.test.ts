import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { render } from 'vitest-browser-svelte';
import { inventedMails, mailCounts, mailPage, tags as defaultTags } from '../../e2e/mails';
import type { components } from '../lib/api/schema';
import { GROUP_MS } from '../lib/home/grouped';
import { locale } from '../lib/i18n/locale.svelte';
import '../lib/ui/tokens.css';
import Page from './+page.svelte';

type Schemas = components['schemas'];
type Query = Record<string, string | number | boolean | string[]>;

const mocks = vi.hoisted(() => ({
	get: vi.fn(),
	listeners: new Set<{ onConnect(): void; onEvent(event: unknown): void }>()
}));
vi.mock('../lib/api/app', () => ({ api: { GET: mocks.get } }));
vi.mock('../lib/nav/unread.svelte', () => ({ unread: { count: null } }));
vi.mock('../lib/events/hub.svelte', () => ({
	events: {
		subscribe(listener: { onConnect(): void; onEvent(event: unknown): void }) {
			mocks.listeners.add(listener);
			return () => mocks.listeners.delete(listener);
		}
	}
}));

const account = (over: object = {}) => ({
	id: 1,
	email: 'ann@example.com',
	status: 'connected',
	last_error: null,
	last_sync_at: '2026-01-05T09:00:00Z',
	...over
});

let mails: Schemas['MailDto'][];
let accounts: unknown[];
let tags: Schemas['TagDto'][];
let waiting: number;
let pausedUntil: string | null;
/** The path whose requests fail. */
let failing: string | null;

const searchOf = (query: Query = {}) =>
	new URLSearchParams(
		Object.entries(query).flatMap(([key, value]) => [value].flat().map((one) => [key, String(one)]))
	);

beforeEach(() => {
	locale.set('en');
	mails = inventedMails(Date.now());
	accounts = [account()];
	tags = defaultTags;
	waiting = 0;
	pausedUntil = null;
	failing = null;
	mocks.get.mockReset().mockImplementation((path: string, init?: { params: { query: Query } }) => {
		const query = searchOf(init?.params.query);
		const answers: Record<string, () => unknown> = {
			'/api/v1/accounts': () => ({ accounts, connectable: [] }),
			'/api/v1/tags': () => tags,
			'/api/v1/sync': () => ({ paused: false, running: false, next_sync_at: null, waiting }),
			'/api/v1/classifier/status': () => ({ paused_until: pausedUntil }),
			'/api/v1/mails': () => mailPage(mails, query),
			'/api/v1/mails/counts': () => mailCounts(mails, query)
		};
		return Promise.resolve({ data: path === failing ? undefined : answers[path]() });
	});
});
afterEach(() => vi.useRealTimers());

const tell = (type: string) => mocks.listeners.forEach((one) => one.onEvent({ type }));
const loads = () => mocks.get.mock.calls.filter(([path]) => path === '/api/v1/tags').length;
/** Only the mails that `keep` holds. */
const only = (keep: (mail: Schemas['MailDto']) => boolean) => (mails = mails.filter(keep));

describe('what needs attention', () => {
	it('is the number, the five newest mails, and a link to all', async () => {
		const screen = await render(Page);
		const title = screen.getByRole('heading', { level: 1 });
		await expect.element(title).toHaveTextContent('8 mails need your attention.');
		const all = '/inbox?is=unread&tag=important';
		await expect.element(title.getByRole('link')).toHaveAttribute('href', all);
		await expect
			.element(screen.getByRole('link', { name: 'See all 8' }))
			.toHaveAttribute('href', all);
		const rows = screen.getByRole('link', { name: /Agence Lumière/ });
		expect(rows.elements().map((row) => row.getAttribute('href'))).toEqual(
			[1000, 992, 984, 976, 968].map((id) => `${all}&mail=${id}`)
		);
		await expect.element(rows.first()).toMatchTextContent(/L'agence demande de confirmer/);
	});

	it('is one mail, without a link to all', async () => {
		only((mail) => mail.id === 1000);
		const screen = await render(Page);
		await expect
			.element(screen.getByRole('heading', { level: 1 }))
			.toHaveTextContent('1 mail needs your attention.');
		expect(screen.getByRole('link', { name: /See all/ }).elements()).toHaveLength(0);
	});

	it('never shows a text as HTML, nor lets a name turn the row around', async () => {
		only((mail) => mail.id === 1000);
		mails = [{ ...mails[0], sender_name: 'Ann\u202egnp', summary: '<b>bold</b>' }];
		const screen = await render(Page);
		await expect.element(screen.getByText('<b>bold</b>')).toBeVisible();
		await expect.element(screen.getByText('Anngnp', { exact: true })).toBeVisible();
	});
});

it('says that nothing is left, and shows no number at 0', async () => {
	mails = [];
	const screen = await render(Page);
	await expect.element(screen.getByText('Nothing needs your attention.')).toBeVisible();
	expect(screen.getByRole('link').elements()).toHaveLength(0);
	expect(screen.getByRole('list').elements()).toHaveLength(0);
	expect(screen.getByRole('heading').elements()).toHaveLength(1);
});

it('links each other number to what it counted', async () => {
	// All received now: "since yesterday" holds them whatever the hour.
	mails = mails.map((mail) => ({ ...mail, received_at: new Date().toISOString() }));
	const screen = await render(Page);
	const links: [RegExp, string][] = [
		[/^7 mails could not be sorted/, '?is=unread&is=sort_failed'],
		[/^8 mails look like phishing/, '?is=unread&is=phishing'],
		[/^16 mails to read when you want/, '?is=unread&tag=personal&tag=work&tag=transaction'],
		[/^45 mails$/, '?in=everywhere&is=tagged&date=2d'],
		[/^7 Newsletters/, '?in=everywhere&tag=newsletter&date=2d'],
		[/^8 spam mails set aside/, '?in=inbox&in=junk&tag=spam&date=2d']
	];
	for (const [name, search] of links) {
		await expect
			.element(screen.getByRole('link', { name }))
			.toHaveAttribute('href', `/inbox${search}`);
	}
	await expect
		.element(screen.getByRole('link', { name: /to read/ }))
		.toMatchTextContent(/Personal, Work, Purchases & invoices$/);
});

it('leaves out what is to be read when no tag is', async () => {
	tags = defaultTags.filter((tag) => ['important', 'spam'].includes(tag.key));
	const screen = await render(Page);
	await expect.element(screen.getByText(/need your attention/)).toBeVisible();
	expect(screen.getByText(/to read when you want/).elements()).toHaveLength(0);
});

it('names a tag that was deleted by its key', async () => {
	mails = [{ ...mails[0], tag: 'garden', received_at: new Date().toISOString() }];
	const screen = await render(Page);
	await expect.element(screen.getByRole('link', { name: '1 garden' })).toBeVisible();
});

describe('the warnings', () => {
	it('lead to the settings for an account', async () => {
		accounts = [
			account({ status: 'needs_reconnect' }),
			account({ id: 2, email: 'bob@example.org', last_error: 'provider_unavailable' })
		];
		const screen = await render(Page);
		for (const name of [
			'ann@example.com must be connected again.',
			'The last sync could not reach bob@example.org.'
		]) {
			await expect.element(screen.getByRole('link', { name })).toHaveAttribute('href', '/settings');
		}
	});

	it('say how many mails wait, and until when Claude is paused', async () => {
		mails = [];
		waiting = 3;
		pausedUntil = new Date(Date.now() + 3 * 86_400_000).toISOString();
		const screen = await render(Page);
		await expect
			.element(screen.getByText(/^3 mails are waiting to be sorted\. Claude is paused until .+\.$/))
			.toBeVisible();
		await expect
			.element(screen.getByRole('heading', { level: 1 }))
			.toHaveTextContent('Nothing yet, but 3 mails are waiting to be sorted.');
	});
});

it('invites to connect a first account', async () => {
	mails = [];
	accounts = [];
	const screen = await render(Page);
	await expect.element(screen.getByText('No mailbox is connected yet.')).toBeVisible();
	await expect.element(screen.getByRole('link')).toHaveAttribute('href', '/settings');
});

describe('a failure', () => {
	it.each([
		'/api/v1/accounts',
		'/api/v1/tags',
		'/api/v1/sync',
		'/api/v1/classifier/status',
		'/api/v1/mails',
		'/api/v1/mails/counts'
	])('of %s says nothing about the mails, and can be retried', async (path) => {
		mails = [];
		failing = path;
		const screen = await render(Page);
		await expect.element(screen.getByText('Home could not be loaded.')).toBeVisible();
		expect(screen.getByRole('heading').elements()).toHaveLength(0);
		failing = null;
		await screen.getByRole('button', { name: 'Try again' }).click();
		await expect.element(screen.getByText('Nothing needs your attention.')).toBeVisible();
		await expect.element(screen.getByText('Home could not be loaded.')).not.toBeInTheDocument();
	});

	it('keeps the numbers, and no longer says that nothing is left', async () => {
		only((mail) => mail.tag !== 'important' && mail.sorted);
		const screen = await render(Page);
		await expect.element(screen.getByText('Nothing needs your attention.')).toBeVisible();
		failing = '/api/v1/sync';
		tell('mails_changed');
		await expect.element(screen.getByText(/could not be refreshed/)).toBeVisible();
		await expect
			.element(screen.getByText('Nothing among the mails received so far.'))
			.toBeVisible();
		await expect.element(screen.getByText(/mails to read when you want/)).toBeVisible();
	});
});

describe('the numbers follow', () => {
	it.each(['mails_changed', 'tags_changed', 'accounts_changed', 'sync_changed'])(
		'%s, once for those that come together',
		async (type) => {
			const screen = await render(Page);
			await expect.element(screen.getByText(/need your attention/)).toBeVisible();
			only((mail) => mail.id === 1000);
			tell(type);
			tell(type);
			tell('job');
			await expect.element(screen.getByText(/needs your attention/)).toBeVisible();
			await new Promise((done) => setTimeout(done, GROUP_MS + 200));
			expect(loads()).toBe(2);
		}
	);

	it('a new connection', async () => {
		const screen = await render(Page);
		await expect.element(screen.getByText(/need your attention/)).toBeVisible();
		mocks.listeners.forEach((one) => one.onConnect());
		await vi.waitFor(() => expect(loads()).toBe(2), 3000);
	});

	it('the return to the page', async () => {
		const screen = await render(Page);
		await expect.element(screen.getByText(/need your attention/)).toBeVisible();
		document.dispatchEvent(new Event('visibilitychange'));
		await vi.waitFor(() => expect(loads()).toBe(2));
	});

	it('the day', async () => {
		vi.useFakeTimers({
			toFake: ['Date', 'setInterval', 'clearInterval'],
			now: new Date(2026, 11, 27, 23, 58, 30)
		});
		const since = () =>
			mocks.get.mock.calls
				.map(([, init]) => (init as { params: { query: Query } } | undefined)?.params.query.since)
				.filter(Boolean)
				.at(-1);
		const screen = await render(Page);
		await expect.element(screen.getByRole('heading', { level: 1 })).toBeVisible();
		vi.advanceTimersByTime(60_000);
		expect(loads()).toBe(1);
		expect(since()).toBe(new Date(2026, 11, 26).toISOString());
		vi.advanceTimersByTime(60_000);
		await vi.waitFor(() => expect(since()).toBe(new Date(2026, 11, 27).toISOString()));
	});

	it('nothing once the page is left', async () => {
		const screen = await render(Page);
		await expect.element(screen.getByText(/need your attention/)).toBeVisible();
		tell('mails_changed');
		await screen.unmount();
		await new Promise((done) => setTimeout(done, GROUP_MS + 200));
		expect(loads()).toBe(1);
		expect(mocks.listeners.size).toBe(0);
	});
});

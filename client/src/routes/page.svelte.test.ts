import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { page as browser } from 'vitest/browser';
import { render } from 'vitest-browser-svelte';
import { inventedMails, mailCounts, mailPage, tags as defaultTags } from '../../e2e/mails';
import type { components } from '../lib/api/schema';
import type { TokenStore } from '../lib/auth/token-store';
import { GROUP_MS } from '../lib/status/grouped';
import { messages } from '../lib/ui';
import { locale } from '../lib/i18n/locale.svelte';
import '../lib/ui/tokens.css';
import '../lib/ui/base.css';
import Page from './+page.svelte';

type Schemas = components['schemas'];
type Query = Record<string, string | number | boolean | string[]>;

const mocks = vi.hoisted(() => ({
	get: vi.fn(),
	post: vi.fn(),
	/** What the hub gave to the stream. */
	stream: {} as {
		onConnect(): void;
		onEvent(event: unknown): void;
		onState(state: string): void;
	}
}));
vi.mock('../lib/api/app', () => ({
	api: {
		GET: mocks.get,
		// Sent by the codes every minute: not what these tests count.
		POST: (path: string, ...rest: unknown[]): unknown =>
			path === '/api/v1/sync/watch' ? Promise.resolve({}) : mocks.post(path, ...rest)
	}
}));
vi.mock('../lib/nav/unread.svelte', () => ({ unread: { count: null } }));
// The real hub, on a stream the test drives.
vi.mock('../lib/events/hub.svelte', async (original) => {
	const { createEventHub } = await original<typeof import('../lib/events/hub.svelte')>();
	const events = createEventHub((options) => {
		Object.assign(mocks.stream, options);
		return new Promise(() => {});
	});
	events.start({ tokens: {} as TokenStore, onUnauthorized: () => {} });
	return { events };
});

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
let codes: Schemas['CodeDto'][];
let waiting: number;
let paused: boolean;
let pausedUntil: string | null;
/** The path whose requests fail, or those of them with a parameter: `path?name`. */
let failing: string | null;

const searchOf = (query: Query = {}) =>
	new URLSearchParams(
		Object.entries(query).flatMap(([key, value]) => [value].flat().map((one) => [key, String(one)]))
	);

const isFailing = (path: string, query: URLSearchParams) => {
	const [of, name] = failing?.split('?') ?? [];
	return path === of && (name === undefined || query.has(name));
};

beforeEach(() => {
	locale.set('en');
	mails = inventedMails(Date.now());
	accounts = [account()];
	tags = defaultTags;
	codes = [];
	waiting = 0;
	paused = false;
	mocks.stream.onState('connected');
	pausedUntil = null;
	failing = null;
	mocks.get.mockReset().mockImplementation((path: string, init?: { params: { query: Query } }) => {
		const query = searchOf(init?.params.query);
		const answers: Record<string, () => unknown> = {
			'/api/v1/accounts': () => ({ accounts, connectable: [] }),
			'/api/v1/tags': () => tags,
			'/api/v1/codes': () => ({ items: codes }),
			'/api/v1/sync': () => ({ paused, running: false, next_sync_at: null, waiting }),
			'/api/v1/classifier/status': () => ({ paused_until: pausedUntil }),
			'/api/v1/mails': () => mailPage(mails, query),
			'/api/v1/mails/counts': () => mailCounts(mails, query)
		};
		return Promise.resolve({
			data: isFailing(path, query) ? undefined : answers[path](),
			response: new Response()
		});
	});
});
afterEach(() => vi.useRealTimers());

const tell = (type: string) => mocks.stream.onEvent({ type });
const fakeClock = (now: Date) =>
	vi.useFakeTimers({
		toFake: ['Date', 'setInterval', 'clearInterval', 'setTimeout', 'clearTimeout'],
		now
	});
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

	it('falls back when a mail lacks a name, a summary or a subject, and says it is missing', async () => {
		const [mail] = mails;
		mails = [
			{ ...mail, id: 3, sender_name: null, sender: 'zoe\u202e@example.com', summary: null },
			{ ...mail, id: 2, sender_name: null, sender: null, summary: '', subject: '', gone: true }
		];
		const screen = await render(Page);
		const row = (id: number) => screen.getByRole('listitem').nth(id);
		await expect
			.element(row(0))
			.toMatchTextContent(/^zoe@example\.com .*Visite de mardi : confirmez avant ce soir$/);
		expect(row(0).element().textContent).not.toContain('Missing');
		await expect
			.element(row(1))
			.toMatchTextContent(/^\(unknown sender\) Missing .*\(no subject\)$/);
	});

	it('cannot be told without the tag Important: the rest still shows', async () => {
		tags = defaultTags.filter((tag) => tag.key !== 'important');
		const screen = await render(Page);
		await expect
			.element(screen.getByRole('heading', { level: 1 }))
			.toHaveTextContent(
				'Home cannot tell what needs your attention: the Important tag is missing.'
			);
		await expect.element(screen.getByText('8 mails look like phishing.')).toBeVisible();
		await expect.element(screen.getByText(/^16 mails to read/)).toBeVisible();
	});

	it('never shows a text as HTML, nor lets a name turn the row around', async () => {
		only((mail) => mail.id === 1000);
		mails = [{ ...mails[0], sender_name: 'Ann\u202egnp', summary: '<b>bold</b>' }];
		const screen = await render(Page);
		await expect.element(screen.getByText('<b>bold</b>')).toBeVisible();
		await expect.element(screen.getByText('Anngnp', { exact: true })).toBeVisible();
	});
});

const oneCode = (): Schemas['CodeDto'] => ({
	code: '481516',
	account_id: 1,
	sender: 'no-reply@example.com',
	sender_name: 'Example',
	received_at: new Date().toISOString(),
	expires_at: new Date(Date.now() + 60_000).toISOString(),
	mail_id: 7
});

it('shows a code even when the rest of Home cannot be loaded', async () => {
	codes = [oneCode()];
	failing = '/api/v1/tags';
	const screen = await render(Page);
	await expect.element(screen.getByText('Home could not be loaded.')).toBeVisible();
	await expect.element(screen.getByRole('button', { name: /^Copy the code/ })).toBeVisible();
});

it('shows the codes above the warnings, and the rest without them', async () => {
	codes = [oneCode()];
	paused = true;
	const screen = await render(Page);
	const copy = screen.getByRole('button', { name: /^Copy the code/ });
	await expect.element(copy).toBeVisible();
	const warnings = screen.getByRole('list', { name: 'Warnings' });
	await expect.element(warnings).toBeVisible();
	expect(
		copy.element().compareDocumentPosition(warnings.element()) & Node.DOCUMENT_POSITION_FOLLOWING
	).toBeTruthy();
	await screen.unmount();

	failing = '/api/v1/codes';
	const without = await render(Page);
	await expect.element(without.getByRole('heading', { level: 1 })).toBeVisible();
	expect(without.getByRole('alert').elements()).toHaveLength(0);
	expect(without.getByRole('button', { name: /^Copy the code/ }).elements()).toHaveLength(0);
});

it('says that nothing is left, and shows no number at 0', async () => {
	mails = [];
	const screen = await render(Page);
	await expect.element(screen.getByText('Nothing needs your attention.')).toBeVisible();
	// Only the way to the statistics.
	const links = screen.getByRole('link').elements();
	expect(links.map((link) => link.getAttribute('href'))).toEqual(['/statistics']);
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
		[/^9 spam mails set aside/, '?in=inbox&in=junk&tag=spam&date=2d']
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

it('shows the icon of the phishing line alone in the danger colour', async () => {
	const screen = await render(Page);
	const phishing = screen.getByRole('link', { name: /look like phishing/ });
	const failed = screen.getByRole('link', { name: /could not be sorted/ });
	await expect.element(phishing).toBeVisible();
	const colors = (link: typeof phishing) =>
		[...link.element().children].map((part) => getComputedStyle(part).color);
	const [icon, text, chevron] = colors(phishing);
	const [otherIcon, otherText, otherChevron] = colors(failed);
	// Of the default palette, highlighter in light mode.
	expect(icon).toBe('rgb(155, 28, 28)');
	expect(otherIcon).not.toBe(icon);
	expect([text, chevron, otherText, otherChevron]).toEqual(Array(4).fill('rgb(23, 23, 26)'));
});

it('counts one mail in the singular', async () => {
	waiting = 1;
	mails = [1, 2, 3, 6].map((at) => ({ ...mails[at], received_at: new Date().toISOString() }));
	mails = mails.filter((mail) => mail.tag !== 'transaction');
	const screen = await render(Page);
	for (const text of [
		'Nothing yet, but 1 mail is waiting to be sorted.',
		'1 mail could not be sorted.',
		'1 mail looks like phishing.',
		'1 mail',
		'1 spam mail set aside'
	]) {
		await expect.element(screen.getByText(text, { exact: true })).toBeVisible();
	}
	await expect.element(screen.getByText(/^1 mail to read when you want/)).toBeVisible();
});

it('shows the spam when nothing else was sorted', async () => {
	only((mail) => mail.location === 'junk');
	mails = mails.map((mail) => ({ ...mail, received_at: new Date().toISOString() }));
	const screen = await render(Page);
	await expect.element(screen.getByRole('link').first()).toHaveTextContent('1 spam mail set aside');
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

describe('to reply and waiting', () => {
	const part = (name: string) => browser.getByRole('region', { name });
	const names = (name: string) =>
		part(name)
			.getByRole('listitem')
			.elements()
			.map((one) => /To: \S+|^\D+/.exec(one.textContent.trim())![0].trim());
	const settled = (ids: number[], settled: boolean) => [
		'/api/v1/mails/settle',
		{ body: { ids, settled } }
	];
	/** The server settles, with an earlier mail of the conversation. */
	const take = () =>
		mocks.post.mockImplementation((_: string, asked: { body: { ids: number[] } }) =>
			Promise.resolve({ data: { changed: [...asked.body.ids, 7] } })
		);
	beforeEach(() => {
		while (messages.current) messages.hide();
		mocks.post.mockReset();
		const [mail] = mails;
		const quiet = { ...mail, is_read: true, tag: 'work', summary: null, to_reply: true };
		mails = [
			...[7, 6, 5, 4, 3, 2, 1].map((id) => ({ ...quiet, id: 100 + id, sender_name: 'Zoé' })),
			{
				...quiet,
				id: 50,
				to_reply: false,
				waiting: true,
				sent: true,
				location: 'sent' as const,
				recipients: ['bob@example.org']
			}
		];
	});

	it('are the five newest of each, their number, and links to the list', async () => {
		await render(Page);
		await expect
			.element(browser.getByRole('heading', { level: 1 }))
			.toHaveTextContent('Nothing new, but 7 mails wait for your reply.');
		await expect
			.element(part('To reply').getByRole('link', { name: '7 mails' }))
			.toHaveAttribute('href', '/inbox?is=to_reply');
		expect(names('To reply')).toHaveLength(5);
		await expect
			.element(part('To reply').getByRole('link', { name: /Zoé/ }).first())
			.toHaveAttribute('href', '/inbox?is=to_reply&mail=107');
		await expect
			.element(part('Waiting for a reply').getByRole('link', { name: '1 mail' }))
			.toHaveAttribute('href', '/inbox?in=everywhere&is=waiting');
		expect(names('Waiting for a reply')).toEqual(['To: bob@example.org']);
	});

	it('keep the focus when Home loads again', async () => {
		await render(Page);
		const button = part('To reply').getByRole('button', { name: 'Handled' }).nth(1);
		await expect.element(button).toBeVisible();
		const element = button.element() as HTMLElement;
		element.focus();
		only((mail) => mail.id !== 101);
		tell('mails_changed');
		await expect.element(part('To reply').getByText('6 mails'), { timeout: 3000 }).toBeVisible();
		expect(document.activeElement).toBe(element);
	});

	it('are absent when empty', async () => {
		only((mail) => mail.id === 50);
		await render(Page);
		await expect.element(part('Waiting for a reply')).toBeVisible();
		expect(part('To reply').elements()).toHaveLength(0);
	});

	it('leave at once when settled, the next button takes the focus, and Undo brings them back', async () => {
		take();
		await render(Page);
		const buttons = part('To reply').getByRole('button', { name: 'Handled' });
		await buttons.first().click();
		expect(messages.current?.text).toBe('Mail marked as handled.');
		await expect.element(part('To reply').getByText('6 mails')).toBeVisible();
		await expect.element(buttons.first()).toHaveFocus();
		await vi.waitFor(() => expect(mocks.post).toHaveBeenCalledTimes(1));
		messages.undo();
		await expect.element(part('To reply').getByText('7 mails')).toBeVisible();
		await vi.waitFor(() => expect(messages.current?.text).toBe('Action undone.'));
		expect(mocks.post.mock.calls).toEqual([settled([107], true), settled([107, 7], false)]);
	});

	it('stay away while an older load comes in, and leave with the last one', async () => {
		let answer: (value: unknown) => void = () => {};
		mocks.post.mockReturnValue(new Promise((done) => (answer = done)));
		only((mail) => mail.id === 50);
		await render(Page);
		await part('Waiting for a reply').getByRole('button', { name: 'Stop waiting' }).click();
		await expect.element(part('Waiting for a reply')).not.toBeInTheDocument();
		expect(messages.current?.text).toBe('No longer waiting for a reply.');
		mails = [
			...mails,
			{ ...mails[0], id: 40, to_reply: true, waiting: false, sent: false, location: 'inbox' }
		];
		tell('mails_changed');
		// What it brought is on screen: the only mail to reply is new.
		await expect.element(part('To reply'), { timeout: 3000 }).toBeVisible();
		await expect
			.element(browser.getByRole('heading', { level: 1 }))
			.toHaveTextContent('Nothing new, but 1 mail waits for your reply.');
		expect(part('Waiting for a reply').elements()).toHaveLength(0);
		answer({ data: { changed: [50] } });
		// Asked for since the answer, a load is believed: the mail waits again.
		await new Promise((done) => setTimeout(done, 5));
		tell('mails_changed');
		await expect.element(part('Waiting for a reply'), { timeout: 3000 }).toBeVisible();
	});

	/** Presses the first button, undoes before `end` comes, then waits for the last message. */
	async function undoEarly(end: Promise<unknown>, release: () => void) {
		mocks.post.mockReturnValueOnce(end);
		await render(Page);
		await part('To reply').getByRole('button', { name: 'Handled' }).first().click();
		await expect.element(part('To reply').getByText('6 mails')).toBeVisible();
		messages.undo();
		release();
		await vi.waitFor(() => expect(messages.current?.text).toBe('Action undone.'));
		await expect.element(part('To reply').getByText('7 mails')).toBeVisible();
	}

	it('undone before the answer, take back what it says, and stay', async () => {
		take();
		let answer: (value: unknown) => void = () => {};
		await undoEarly(new Promise((done) => (answer = done)), () =>
			answer({ data: { changed: [107, 7] } })
		);
		expect(mocks.post.mock.calls).toEqual([settled([107], true), settled([107, 7], false)]);
	});

	it('undone when the answer is lost, are taken back all the same', async () => {
		take();
		let lose: (error: Error) => void = () => {};
		await undoEarly(new Promise((_, fail) => (lose = fail)), () => lose(new TypeError('invented')));
		expect(mocks.post.mock.calls).toEqual([settled([107], true), settled([107], false)]);
	});

	it('undone before a refusal, ask nothing more', async () => {
		let answer: (value: unknown) => void = () => {};
		await undoEarly(new Promise((done) => (answer = done)), () => answer({ data: undefined }));
		expect(mocks.post).toHaveBeenCalledTimes(1);
	});

	it('say that Undo was refused', async () => {
		take();
		await render(Page);
		await part('To reply').getByRole('button', { name: 'Handled' }).first().click();
		await vi.waitFor(() => expect(mocks.post).toHaveBeenCalledTimes(1));
		mocks.post.mockResolvedValue({ data: undefined });
		messages.undo();
		await vi.waitFor(() =>
			expect(messages.current?.text).toBe('The follow-up could not be changed for 1 mail.')
		);
	});

	it('end on the last of three quick choices', async () => {
		take();
		let answer: (value: unknown) => void = () => {};
		mocks.post.mockReturnValueOnce(new Promise((done) => (answer = done)));
		await render(Page);
		const first = part('To reply').getByRole('button', { name: 'Handled' }).first();
		await first.click();
		messages.undo();
		await expect.element(part('To reply').getByText('7 mails')).toBeVisible();
		await first.click();
		answer({ data: { changed: [107] } });
		await vi.waitFor(() =>
			expect(mocks.post.mock.calls).toEqual([
				settled([107], true),
				settled([107], false),
				settled([107], true)
			])
		);
	});

	it('give the focus to the button before, or to the sentence once none is left', async () => {
		take();
		await render(Page);
		const buttons = part('To reply').getByRole('button', { name: 'Handled' });
		await expect.element(buttons.nth(4)).toBeVisible();
		await buttons.nth(4).click();
		await expect.element(buttons.nth(3)).toHaveFocus();
		await part('Waiting for a reply').getByRole('button').click();
		await expect.element(browser.getByRole('heading', { level: 1 })).toHaveFocus();
	});

	it.each([
		['refused', () => Promise.resolve({ data: undefined })],
		['lost', () => Promise.reject(new TypeError('invented'))]
	])('come back when the request is %s, without Undo', async (_, end) => {
		mocks.post.mockImplementation(end);
		await render(Page);
		await part('To reply').getByRole('button', { name: 'Handled' }).first().click();
		await vi.waitFor(() =>
			expect(messages.current?.text).toBe('The follow-up could not be changed for 1 mail.')
		);
		expect(messages.current?.undo).toBeUndefined();
		await expect.element(part('To reply').getByText('7 mails')).toBeVisible();
	});
});

describe('the warnings', () => {
	it('lead to the settings for an account to connect again or out of reach', async () => {
		only((mail) => mail.sorted);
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
		await expect.element(screen.getByText(/^Claude is paused until .+\.$/)).toBeVisible();
		await expect
			.element(screen.getByRole('heading', { level: 1 }))
			.toHaveTextContent('Nothing yet, but 3 mails are waiting to be sorted.');
		expect(screen.getByText(/are waiting to be sorted/).elements()).toHaveLength(1);
	});

	it('gather what asks for nothing in one line, which opens on each of them', async () => {
		accounts = [
			account({ status: 'needs_reconnect' }),
			account({ id: 2, email: 'bob@example.org', last_error: 'provider_unavailable' }),
			account({ id: 3, email: 'eve@example.net', last_error: 'provider_unavailable' })
		];
		paused = true;
		waiting = 1;
		const failed = mailCounts(mails, searchOf({ unread: true, sort_failed: true })).total;
		expect(failed).toBeGreaterThan(1);
		const screen = await render(Page);
		const all = screen.getByRole('list', { name: 'Warnings' });
		await expect.element(all).toBeVisible();
		const shown = [...all.element().children].map((line) =>
			(line.querySelector('summary') ?? line).textContent.trim()
		);
		expect(shown).toEqual([
			'ann@example.com must be connected again.',
			'8 mails look like phishing.',
			'The sync is paused.',
			`2 accounts out of reach, 1 mail waiting, ${failed} mails not sorted`
		]);
		const icons = [...all.element().children].map((line) => line.querySelector('svg')!.classList);
		expect(icons.map((names) => names.contains('lucide-info'))).toEqual([
			false,
			false,
			false,
			true
		]);
		const inside = screen.getByRole('link', { name: `${failed} mails could not be sorted.` });
		expect(inside.elements()).toHaveLength(0);
		await screen.getByText(/^2 accounts out of reach/).click();
		await expect.element(inside).toHaveAttribute('href', '/inbox?is=unread&is=sort_failed');
		for (const email of ['bob@example.org', 'eve@example.net']) {
			await expect
				.element(screen.getByRole('link', { name: `The last sync could not reach ${email}.` }))
				.toHaveAttribute('href', '/settings');
		}
		await expect.element(screen.getByText('1 mail is waiting to be sorted.')).toBeVisible();
	});

	it('gather a pause of Claude under the sentence that says how many mails wait', async () => {
		mails = mails.filter((mail) => !mail.sorted && !mail.is_read).slice(0, 1);
		accounts = [account({ last_error: 'provider_unavailable' })];
		waiting = 3;
		pausedUntil = new Date(Date.now() + 3 * 86_400_000).toISOString();
		const screen = await render(Page);
		await screen.getByText('1 account out of reach, Claude paused, 1 mail not sorted').click();
		await expect.element(screen.getByText(/^Claude is paused until .+\.$/)).toBeVisible();
	});

	it('stay open when the numbers change', async () => {
		accounts = [account({ last_error: 'provider_unavailable' })];
		waiting = 2;
		const screen = await render(Page);
		const line = screen.getByText(/^1 account out of reach, 2 mails waiting/);
		await line.click();
		expect(getComputedStyle(line.element(), '::first-letter').textTransform).toBe('uppercase');
		waiting = 5;
		tell('sync_changed');
		await expect.element(screen.getByText('5 mails are waiting to be sorted.')).toBeVisible();
	});
});

it('gives the hour of a pause that ends today, until it is over', async () => {
	fakeClock(new Date(2026, 11, 27, 13, 50));
	only((mail) => mail.sorted);
	waiting = 3;
	pausedUntil = new Date(2026, 11, 27, 14, 0).toISOString();
	const screen = await render(Page);
	await expect
		.element(screen.getByText(/Claude is paused/))
		.toHaveTextContent('3 mails are waiting to be sorted. Claude is paused until 02:00 PM.');
	await expect.element(screen.getByText(/Claude is paused/)).toBeVisible();
	const icon = screen
		.getByText(/Claude is paused/)
		.element()
		.parentElement!.querySelector('svg')!;
	expect(icon.classList.contains('lucide-info')).toBe(true);
	vi.advanceTimersByTime(10 * 60_000);
	await expect.element(screen.getByText(/Claude is paused/)).not.toBeInTheDocument();
	expect(loads()).toBe(1);
});

it('says that the sync is paused', async () => {
	mails = [];
	paused = true;
	const screen = await render(Page);
	await expect
		.element(screen.getByRole('link', { name: 'The sync is paused.' }))
		.toHaveAttribute('href', '/settings#sync');
	await expect.element(screen.getByText('Nothing among the mails received so far.')).toBeVisible();
});

it('leads to the mails gone from a mailbox', async () => {
	const prune = { status: 'suspended', missing: 240, kept: 1100, accepted: null };
	accounts = [account({ prune: prune as Schemas['PruneStateDto'] })];
	const screen = await render(Page);
	await expect
		.element(
			screen.getByRole('link', { name: 'Many mails are gone from ann@example.com: check them.' })
		)
		.toHaveAttribute('href', '/settings#sync');
});

it('follows the mails gone from a mailbox with the resyncs, and only them', async () => {
	const prune = { status: 'suspended', missing: 240, kept: 1100, accepted: null };
	accounts = [account({ prune: prune as Schemas['PruneStateDto'] })];
	const screen = await render(Page);
	const warning = screen.getByRole('link', { name: /^Many mails are gone/ });
	await expect.element(warning).toBeVisible();
	accounts = [account({ prune: { ...prune, accepted: 240 } as Schemas['PruneStateDto'] })];
	const before = loads();
	mocks.stream.onEvent({ type: 'job', job: { kind: 'mails_read' } });
	await new Promise((resolve) => setTimeout(resolve, 1000));
	expect(loads()).toBe(before);
	mocks.stream.onEvent({ type: 'job', job: { kind: 'resync' } });
	await expect.element(warning).not.toBeInTheDocument();
});

it('says that some mails are not sorted, or not there yet', async () => {
	only((mail) => !mail.sorted);
	const screen = await render(Page);
	await expect.element(screen.getByText('Nothing among the sorted mails.')).toBeVisible();
	mails = [];
	accounts = [account({ last_sync_at: null })];
	tell('mails_changed');
	await expect.element(screen.getByText('The first sync is not finished.')).toBeVisible();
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
		'/api/v1/mails?to_reply',
		'/api/v1/mails?waiting',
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
		await expect.element(screen.getByText(/may be out of date/)).toBeVisible();
		await expect
			.element(screen.getByText('Nothing among the mails received so far.'))
			.toBeVisible();
		await expect.element(screen.getByText(/mails to read when you want/)).toBeVisible();
	});
});

describe('a server that does not answer', () => {
	beforeEach(() => only((mail) => mail.tag !== 'important' && mail.sorted));

	it('is no reason to say that nothing is left, once the stream is down', async () => {
		fakeClock(new Date(2026, 11, 27, 13, 0));
		const screen = await render(Page);
		await expect.element(screen.getByText('Nothing needs your attention.')).toBeVisible();
		mocks.stream.onState('reconnecting');
		vi.advanceTimersByTime(4000);
		await expect.element(screen.getByText('Nothing needs your attention.')).toBeVisible();
		vi.advanceTimersByTime(1000);
		await expect.element(screen.getByText(/may be out of date/)).toBeVisible();
		await expect
			.element(screen.getByText('Nothing among the mails received so far.'))
			.toBeVisible();
		mocks.stream.onState('connected');
		await expect.element(screen.getByText('Nothing needs your attention.')).toBeVisible();
		await expect.element(screen.getByText(/may be out of date/)).not.toBeInTheDocument();
	});

	it('fails the load after 15 s', async () => {
		fakeClock(new Date(2026, 11, 27, 13, 0));
		mocks.get.mockImplementation(() => new Promise(() => {}));
		const screen = await render(Page);
		await expect.element(screen.getByRole('status').filter({ hasText: 'Loading…' })).toBeVisible();
		vi.advanceTimersByTime(14_000);
		await expect.element(screen.getByRole('status').filter({ hasText: 'Loading…' })).toBeVisible();
		vi.advanceTimersByTime(1000);
		await expect.element(screen.getByText('Home could not be loaded.')).toBeVisible();
		await expect
			.element(screen.getByRole('status').filter({ hasText: 'Loading…' }))
			.not.toBeInTheDocument();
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
			await expect.element(screen.getByText(/needs your attention/)).toBeVisible();
			await new Promise((done) => setTimeout(done, GROUP_MS + 200));
			expect(loads()).toBe(2);
		}
	);

	it('no job', async () => {
		const screen = await render(Page);
		await expect.element(screen.getByText(/need your attention/)).toBeVisible();
		tell('job');
		await new Promise((done) => setTimeout(done, GROUP_MS + 200));
		expect(loads()).toBe(1);
	});

	it('a new connection', async () => {
		const screen = await render(Page);
		await expect.element(screen.getByText(/need your attention/)).toBeVisible();
		mocks.stream.onConnect();
		await vi.waitFor(() => expect(loads()).toBe(2), 3000);
	});

	it('the return to the page', async () => {
		const screen = await render(Page);
		await expect.element(screen.getByText(/need your attention/)).toBeVisible();
		document.dispatchEvent(new Event('visibilitychange'));
		await vi.waitFor(() => expect(loads()).toBe(2));
	});

	it('not the page being hidden', async () => {
		const screen = await render(Page);
		await expect.element(screen.getByText(/need your attention/)).toBeVisible();
		const hidden = vi.spyOn(document, 'visibilityState', 'get').mockReturnValue('hidden');
		document.dispatchEvent(new Event('visibilitychange'));
		hidden.mockRestore();
		await new Promise((done) => setTimeout(done, 100));
		expect(loads()).toBe(1);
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
		await screen.unmount();
		const asked = loads();
		vi.advanceTimersByTime(86_400_000);
		expect(loads()).toBe(asked);
	});

	it('nothing once the page is left', async () => {
		const screen = await render(Page);
		await expect.element(screen.getByText(/need your attention/)).toBeVisible();
		tell('mails_changed');
		await screen.unmount();
		await new Promise((done) => setTimeout(done, GROUP_MS + 200));
		expect(loads()).toBe(1);
		tell('mails_changed');
		await new Promise((done) => setTimeout(done, GROUP_MS + 200));
		expect(loads()).toBe(1);
	});
});

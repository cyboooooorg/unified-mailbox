import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { page as browser, userEvent } from 'vitest/browser';
import { render } from 'vitest-browser-svelte';
import {
	conversationOf,
	inventedMails,
	mailPage,
	folders,
	tags,
	THREAD,
	threadMails
} from '../../../e2e/mails';
import type { components } from '../../lib/api/schema';
import { locale } from '../../lib/i18n/locale.svelte';
import { CHANGES_MS } from '../../lib/inbox/list.svelte';
import * as app from '../../lib/reader/fixtures-app.svelte';
import { messages } from '../../lib/ui';
import { hovers } from '../../lib/ui/width.svelte';
import '../../lib/ui/tokens.css';
import Page from './+page.svelte';

type Schemas = components['schemas'];
type Query = Record<string, string | number | boolean | (string | number)[]>;

const mocks = vi.hoisted(() => ({
	session: { signedIn: true },
	goto: vi.fn(),
	get: vi.fn(),
	put: vi.fn(),
	post: vi.fn(),
	listeners: new Set<{ onConnect(): void; onEvent(event: unknown): void }>()
}));
vi.mock('$app/navigation', () => ({ goto: mocks.goto }));
vi.mock('$app/state', () => import('../../lib/reader/fixtures-app.svelte'));
vi.mock('../../lib/api/app', () => ({
	api: { GET: mocks.get, PUT: mocks.put, POST: mocks.post }
}));
// An open mail is never marked as read on its own here: on a slow machine, that came
// before what a test does with it. The reader's own tests cover it.
vi.mock('../../lib/reader/read-timer', () => ({ readTimer: () => () => {} }));
vi.mock('../../lib/auth/session.svelte', () => ({ session: mocks.session }));
vi.mock('../../lib/events/hub.svelte', () => ({
	events: {
		subscribe(listener: { onConnect(): void; onEvent(event: unknown): void }) {
			mocks.listeners.add(listener);
			return () => mocks.listeners.delete(listener);
		}
	}
}));

const account = (id: number, email: string) => ({
	id,
	provider: 'gmail',
	email,
	status: 'connected',
	last_error: null,
	last_sync_at: null
});
const markJob = { id: 20, kind: 'mails_read', status: 'succeeded', done: 2, failed: 0, total: 2 };

let mails: Schemas['MailDto'][];
let accounts: unknown[];
let failing: boolean;
let job: Record<string, unknown>;
let jobStatus: number;

const answer = (data: unknown, status = 200) =>
	Promise.resolve({ data, response: { status, ok: status < 400 } });

/** Its facts, from the mail of the list: a text only, so that no view is asked for. */
function factsOf(id: number) {
	const mail = mails.find((one) => one.id === id);
	if (!mail) return answer(undefined, 404);
	const { preview, ...rest } = mail;
	return answer({
		...rest,
		authenticated: true,
		reason: null,
		gone_since: null,
		text: preview,
		text_truncated: false,
		formatted: false
	});
}

beforeEach(async () => {
	mails = inventedMails(Date.now());
	accounts = [account(1, 'ann@example.com'), account(2, 'ann@example.org')];
	failing = false;
	job = markJob;
	jobStatus = 200;
	mocks.session.signedIn = true;
	document.documentElement.removeAttribute('data-density');
	mocks.goto.mockReset();
	app.arrive('');
	mocks.put.mockReset().mockImplementation(() => answer(undefined, 204));
	mocks.post.mockReset().mockImplementation(() => answer({ job_id: 20 }, 202));
	mocks.get
		.mockReset()
		.mockImplementation(
			(path: string, options?: { params: { query: Query; path?: { id: number } } }) => {
				if (path === '/api/v1/accounts') return answer({ accounts, connectable: [] });
				if (path === '/api/v1/tags') return answer(tags);
				if (path === '/api/v1/folders') return answer(folders);
				if (path === '/api/v1/mails/{id}/conversation')
					return answer(conversationOf(mails, options!.params.path!.id));
				if (path === '/api/v1/mails/{id}') return factsOf(options!.params.path!.id);
				if (path === '/api/v1/jobs/{id}')
					return answer(jobStatus === 200 ? job : undefined, jobStatus);
				if (failing) return Promise.reject(new TypeError('Failed to fetch'));
				const query = new URLSearchParams();
				for (const [key, value] of Object.entries(options?.params.query ?? {}))
					for (const one of [value].flat()) query.append(key, String(one));
				return answer(mailPage(mails, query));
			}
		);
	messages.hide();
	localStorage.removeItem('unified-mailbox.list-width');
	localStorage.removeItem('unified-mailbox.grouped');
	locale.set('en');
	await browser.viewport(1100, 800);
	window.scrollTo(0, 0);
});

const say = (type: string) => mocks.listeners.forEach((one) => one.onEvent({ type }));
const rows = () => [...document.querySelectorAll('article')];
const focused = () => rows().indexOf(document.activeElement as HTMLElement);
const mailRequests = () => mocks.get.mock.calls.filter(([path]) => path === '/api/v1/mails').length;

async function open(search = '') {
	app.arrive(search);
	const screen = await render(Page);
	await expect.element(screen.getByRole('article').first()).toBeVisible();
	return screen;
}

describe('the list', () => {
	it('shows what each mail is, and hides spam', async () => {
		const screen = await open();
		const first = screen.getByRole('article').first();
		await expect.element(first).toMatchTextContent(/Unread.*Agence Lumière.*Locked.*Important/s);
		await expect.element(screen.getByText('52 mails')).toBeVisible();
		await expect.element(screen.getByText('(no subject)').first()).toBeVisible();
		await expect.element(screen.getByText('Not sorted').first()).toBeVisible();
		await expect.element(screen.getByText('Missing').first()).toBeVisible();
		await expect.element(screen.getByText('Phishing')).not.toBeInTheDocument();
		await expect.element(first).toHaveAttribute('aria-setsize', '52');
	});

	it('says phishing in place of the tag, and who a sent mail went to', async () => {
		mails[0] = {
			...mails[0],
			sent: true,
			recipients: ['bob@example.net'],
			tag: null,
			sorted: false
		};
		mails[1] = { ...mails[1], sent: true, recipients: [] };
		const screen = await open('?spam=shown');
		await expect.element(screen.getByText('To: bob@example.net')).toBeVisible();
		await expect.element(screen.getByRole('article').first()).not.toMatchTextContent(/Not sorted/);
		await expect.element(screen.getByText('To: (no visible recipient)')).toBeVisible();
		const phishing = screen.getByRole('article').nth(3);
		await expect.element(phishing).toMatchTextContent(/Phishing/);
		await expect.element(phishing).not.toMatchTextContent(/Spam/);
	});

	it('fills only the chips the user added', async () => {
		const screen = await open('?is=unread');
		const background = (name: string) =>
			getComputedStyle(screen.getByRole('button', { name: `Remove the filter ${name}` }).element())
				.backgroundColor;
		expect(background('Inbox')).toBe('rgba(0, 0, 0, 0)');
		expect(background('Spam hidden')).toBe('rgba(0, 0, 0, 0)');
		expect(background('Unread')).toBe('rgb(23, 23, 26)');
	});

	it('shows phishing in the danger colour, its icon included', async () => {
		const screen = await open('?spam=shown');
		const label = screen.getByRole('article').nth(3).getByText('Phishing');
		// Of the default palette, highlighter in light mode.
		await expect.element(label).toHaveStyle({ color: 'rgb(155, 28, 28)' });
		expect(getComputedStyle(label.element().querySelector('svg')!).color).toBe('rgb(155, 28, 28)');
	});

	it('falls back on the address, then says that there is none', async () => {
		mails[0] = { ...mails[0], sender_name: null, sender: 'bob@example.net' };
		mails[1] = { ...mails[1], sender_name: null, sender: '' };
		const screen = await open();
		await expect.element(screen.getByText('bob@example.net')).toBeVisible();
		await expect.element(screen.getByText('(unknown sender)')).toBeVisible();
	});

	it('shows the start of a mail without a summary, and neither in compact mode', async () => {
		mails[0] = { ...mails[0], summary: null, preview: 'Start of the mail' };
		const screen = await open();
		const text = screen.getByText('Start of the mail');
		await expect.element(text).toBeVisible();
		document.documentElement.dataset.density = 'compact';
		await expect.element(text).not.toBeVisible();
	});

	it('counts a single mail', async () => {
		mails = mails.slice(0, 1);
		const screen = await open();
		await expect.element(screen.getByText('1 mail', { exact: true })).toBeVisible();
	});

	it('says that the inbox is empty when no filter is to blame', async () => {
		mails = [];
		const screen = await render(Page);
		await expect.element(screen.getByText('Nothing in your inbox.')).toBeVisible();
		await expect.element(screen.getByText('Clear the filters')).not.toBeInTheDocument();
	});

	it('says when more mails could not be loaded, and keeps the others', async () => {
		const screen = await open();
		failing = true;
		await screen.getByRole('button', { name: 'Show more' }).click();
		await expect.element(screen.getByText('The mails could not be loaded.')).toBeVisible();
		expect(rows()).toHaveLength(50);
	});

	it('never renders the text of a mail as HTML', async () => {
		mails[0] = { ...mails[0], subject: '<img src=x>', summary: '<b>bold</b>' };
		const screen = await open();
		await expect.element(screen.getByText('<img src=x>')).toBeVisible();
		await expect.element(screen.getByText('<b>bold</b>')).toBeVisible();
	});

	it('shows more on demand', async () => {
		const screen = await open();
		expect(rows()).toHaveLength(50);
		await screen.getByRole('button', { name: 'Show more' }).click();
		await vi.waitFor(() => expect(rows()).toHaveLength(52));
		await expect.element(screen.getByRole('button', { name: 'Show more' })).not.toBeInTheDocument();
	});

	it('offers to try again when it cannot be loaded', async () => {
		failing = true;
		const screen = await render(Page);
		await expect.element(screen.getByText('The mails could not be loaded.')).toBeVisible();
		failing = false;
		await screen.getByRole('button', { name: 'Try again' }).click();
		await expect.element(screen.getByRole('article').first()).toBeVisible();
	});

	it('leads to Settings without a mailbox', async () => {
		accounts = [];
		mails = [];
		const screen = await render(Page);
		await expect
			.element(screen.getByRole('link', { name: 'Connect one in Settings' }))
			.toHaveAttribute('href', '/settings');
	});

	it('clears the filters that match nothing', async () => {
		app.arrive('?tag=promotion');
		const screen = await render(Page);
		await expect.element(screen.getByText('No mail matches these filters.')).toBeVisible();
		await screen.getByRole('button', { name: 'Clear the filters' }).click();
		expect(mocks.goto).toHaveBeenCalledWith('/inbox', { reset: false });
	});
});

describe('following the server', () => {
	it('shows a new mail by itself at the top of the list', async () => {
		const screen = await open();
		mails = [{ ...mails[1], id: 2000, subject: 'Just arrived' }, ...mails];
		say('mails_changed');
		await expect.element(screen.getByText('Just arrived')).toBeVisible();
	});

	it('asks first when mails are selected', async () => {
		const screen = await open();
		await screen.getByRole('button', { name: 'Select' }).click();
		mails = [{ ...mails[1], id: 2000, subject: 'Just arrived' }, ...mails];
		say('mails_changed');
		const refresh = screen.getByRole('button', { name: 'The list changed. Refresh' });
		await expect.element(refresh).toBeVisible();
		await expect.element(screen.getByText('Just arrived')).not.toBeInTheDocument();
		await refresh.click();
		await expect.element(screen.getByText('Just arrived')).toBeVisible();
		await expect.element(screen.getByText('0 selected')).not.toBeInTheDocument();
	});

	const requests = (path: string) => mocks.get.mock.calls.filter(([one]) => one === path).length;

	it.each([
		['mails_changed', ['/api/v1/mails', '/api/v1/folders']],
		['tags_changed', ['/api/v1/mails', '/api/v1/tags']],
		['accounts_changed', ['/api/v1/mails', '/api/v1/accounts', '/api/v1/folders']],
		['a reconnection', ['/api/v1/mails', '/api/v1/accounts', '/api/v1/folders', '/api/v1/tags']]
	])('reads again what %s may have changed', async (type, paths) => {
		await open();
		await vi.waitFor(() => expect(requests('/api/v1/folders')).toBe(1));
		const before = paths.map(requests);
		if (type === 'a reconnection') mocks.listeners.forEach((one) => one.onConnect());
		else say(type);
		await vi.waitFor(() => expect(paths.map(requests)).toEqual(before.map((count) => count + 1)), {
			timeout: 5000
		});
	});

	it('hears nothing once left', async () => {
		const screen = await open();
		const before = mailRequests();
		say('mails_changed');
		await screen.unmount();
		expect(mocks.listeners.size).toBe(0);
		await new Promise((done) => setTimeout(done, CHANGES_MS + 100));
		expect(mailRequests()).toBe(before);
	});
});

describe('filters', () => {
	it('removes the filter of a chip', async () => {
		const screen = await open('?is=unread');
		await screen.getByRole('button', { name: 'Remove the filter Unread' }).click();
		expect(mocks.goto).toHaveBeenLastCalledWith('/inbox', { reset: false });
		await screen.getByRole('button', { name: 'Remove the filter Spam hidden' }).click();
		expect(mocks.goto.mock.lastCall?.[0]).toContain('spam=shown');
	});

	it('names the account of a folder', async () => {
		const screen = await open('?folder=1:Maison');
		await expect
			.element(screen.getByRole('button', { name: 'Remove the filter Maison (ann@example.com)' }))
			.toBeVisible();
	});

	it.each([
		['Unread', 'is=unread'],
		['Work', 'tag=work'],
		['No tag', 'untagged=1'],
		['ann@example.org', 'account=2'],
		['Travaux', 'folder=1:Maison/Travaux'],
		['Archive', 'archive'],
		['Hide spam', 'spam=shown']
	])('applies %s from the panel', async (name, part) => {
		const screen = await open();
		await screen.getByRole('button', { name: 'Filters' }).click();
		await screen.getByRole('dialog').getByRole('checkbox', { name, exact: true }).click();
		expect(decodeURIComponent(mocks.goto.mock.lastCall?.[0] as string)).toContain(part);
	});

	it('shows the date fields for chosen dates', async () => {
		const screen = await open('?from=2026-12-01');
		await screen.getByRole('button', { name: 'Filters' }).click();
		await expect.element(screen.getByLabelText('From')).toHaveValue('2026-12-01');
		await screen.getByLabelText('To', { exact: true }).fill('2026-12-05');
		await userEvent.tab();
		expect(mocks.goto.mock.lastCall?.[0]).toBe('/inbox?from=2026-12-01&to=2026-12-05');
	});

	it('fits in its panel, whose end closes it', async () => {
		const screen = await open();
		await screen.getByRole('button', { name: 'Filters' }).click();
		const panel = screen.getByRole('dialog');
		await expect.element(panel).toBeVisible();
		const { scrollWidth, clientWidth } = panel.element();
		expect(scrollWidth).toBe(clientWidth);
		await screen.getByRole('button', { name: 'Show 52 mails' }).click();
		await expect.element(panel).not.toBeInTheDocument();
	});
});

describe('the panel', () => {
	async function panelOf(search: string, ready = 'article') {
		app.arrive(search);
		const screen = await render(Page);
		await vi.waitFor(() => expect(document.querySelector(ready)).not.toBeNull());
		await screen.getByRole('button', { name: 'Filters' }).click();
		return screen.getByRole('dialog');
	}

	it.each([
		['Unread', '?is=unread'],
		['Work', '?tag=work'],
		['ann@example.org', '?account=2'],
		['Travaux', '?folder=1:Maison/Travaux'],
		['Archive', '?in=inbox&in=archive']
	])('unticks %s', async (name, search) => {
		const panel = await panelOf(search);
		await panel.getByRole('checkbox', { name, exact: true }).click();
		expect(mocks.goto).toHaveBeenCalledExactlyOnceWith('/inbox', { reset: false });
	});

	it.each(['?in=junk', '?tag=spam'])('cannot hide spam while %s asks for it', async (search) => {
		const panel = await panelOf(search, '.count');
		const hide = panel.getByRole('checkbox', { name: 'Hide spam' });
		await expect.element(hide).toBeDisabled();
		await expect.element(hide).not.toBeChecked();
	});

	it('clears everything, and says when nothing matches', async () => {
		const panel = await panelOf('?tag=promotion&spam=shown', '.empty button');
		await expect.element(panel.getByRole('button', { name: 'No mail' })).toBeVisible();
		await panel.getByRole('button', { name: 'Clear all' }).click();
		expect(mocks.goto).toHaveBeenCalledExactlyOnceWith('/inbox', { reset: false });
	});

	const change = (field: HTMLInputElement, day: string) => {
		field.value = day;
		field.dispatchEvent(new Event('change', { bubbles: true }));
	};

	it('drops a date once its empty field is left', async () => {
		const panel = await panelOf('?from=2026-12-01&to=2026-12-20');
		const from = panel.getByLabelText('From').element() as HTMLInputElement;
		from.focus();
		change(from, '');
		expect(mocks.goto).not.toHaveBeenCalled();
		from.blur();
		expect(mocks.goto).toHaveBeenCalledExactlyOnceWith('/inbox?to=2026-12-20', { reset: false });
	});

	it('waits for the field to be left before it swaps two dates', async () => {
		const panel = await panelOf('?from=2026-12-01&to=2026-12-20');
		const from = panel.getByLabelText('From').element() as HTMLInputElement;
		from.focus();
		change(from, '2026-12-25');
		expect(mocks.goto).not.toHaveBeenCalled();
		from.blur();
		expect(mocks.goto).toHaveBeenCalledTimes(1);
	});
});

describe('read and unread', () => {
	const markTwo = async () => {
		const screen = await open();
		await screen.getByRole('button', { name: 'Select' }).click();
		for (const at of [0, 1]) await screen.getByRole('article').nth(at).click();
		await screen.getByRole('button', { name: 'Mark as read' }).click();
		return screen;
	};
	const unread = () => document.querySelectorAll('article .unread').length;

	it.each(['failed', 'interrupted'])('says that it cannot tell after a job %s', async (status) => {
		job = { ...markJob, status };
		await markTwo();
		await vi.waitFor(() =>
			expect(messages.current?.text).toBe('Some mails may not have been changed.')
		);
	});

	it.each([401, 404])('stops waiting for a job answered %d', async (status) => {
		jobStatus = status;
		await markTwo();
		await vi.waitFor(() =>
			expect(messages.current?.text).toBe('Some mails may not have been changed.')
		);
	});

	it('asks nothing about a job once signed out', async () => {
		mocks.post.mockImplementation(() => {
			mocks.session.signedIn = false;
			return answer({ job_id: 20 }, 202);
		});
		await markTwo();
		await vi.waitFor(() => expect(messages.current?.text).toMatch(/may not/));
		expect(mocks.get.mock.calls.map(([path]) => path as string)).not.toContain('/api/v1/jobs/{id}');
	});

	it('speaks of one mail when one failed', async () => {
		job = { ...markJob, failed: 1 };
		await markTwo();
		await vi.waitFor(() => expect(messages.current?.text).toMatch(/did not take the change/));
	});

	it('puts a selection back when the server refuses it', async () => {
		mocks.post.mockImplementation(() => answer(undefined, 503));
		const screen = await open();
		const before = unread();
		await screen.unmount();
		await markTwo();
		await vi.waitFor(() => expect(messages.current?.text).toBe('2 mails could not be changed.'));
		expect(unread()).toBe(before);
	});

	it('makes unread a selection where everything is read', async () => {
		const screen = await open();
		await screen.getByRole('button', { name: 'Select' }).click();
		for (const at of [3, 4]) await screen.getByRole('article').nth(at).click();
		await screen.getByRole('button', { name: 'Mark as unread' }).click();
		expect(mocks.post.mock.lastCall?.[1]).toMatchObject({ body: { read: false } });
	});

	it('marks a mail from its row', async () => {
		const screen = await open();
		const first = screen.getByRole('article').first();
		await first.hover();
		await first.getByRole('button', { name: 'Mark as read' }).click();
		expect(mocks.put).toHaveBeenCalledExactlyOnceWith('/api/v1/mails/{id}/read', {
			params: { path: { id: 1000 } },
			body: { read: true }
		});
		await expect.element(first.getByRole('button', { name: 'Mark as unread' })).toBeVisible();
	});

	it('says when the mailbox refused, and puts the mail back', async () => {
		mocks.put.mockImplementation(() => answer(undefined, 503));
		const screen = await open();
		const first = screen.getByRole('article').first();
		await first.hover();
		await first.getByRole('button', { name: 'Mark as read' }).click();
		await vi.waitFor(() => expect(messages.current?.text).toMatch(/did not take/));
		await expect.element(first.getByRole('button', { name: 'Mark as read' })).toBeInTheDocument();
	});

	it('marks a selection, only where it changes something, and undoes it', async () => {
		const screen = await open();
		await screen.getByRole('button', { name: 'Select' }).click();
		// Unread, unread, then one already read.
		for (const at of [0, 1, 3]) await screen.getByRole('article').nth(at).click();
		await expect.element(screen.getByText('3 selected')).toBeVisible();
		await screen.getByRole('button', { name: 'Mark as read' }).click();
		expect(mocks.post).toHaveBeenLastCalledWith('/api/v1/mails/read', {
			body: { ids: [1000, 999], read: true }
		});
		await expect.element(screen.getByText('3 selected')).not.toBeInTheDocument();
		messages.current?.undo?.();
		expect(mocks.post).toHaveBeenLastCalledWith('/api/v1/mails/read', {
			body: { ids: [1000, 999], read: false }
		});
	});

	it('says how many mails of a selection failed', async () => {
		job = { ...markJob, failed: 2 };
		const screen = await open();
		await screen.getByRole('button', { name: 'Select' }).click();
		await screen.getByRole('checkbox', { name: 'Select all' }).click();
		await screen.getByRole('button', { name: 'Mark as read' }).click();
		await vi.waitFor(() => expect(messages.current?.text).toBe('2 mails could not be changed.'));
	});

	it('selects with a press on a row on a phone, where no row has a button', async () => {
		await browser.viewport(390, 800);
		const screen = await open();
		expect(document.querySelectorAll('article button')).toHaveLength(0);
		await screen.getByRole('button', { name: 'Select' }).click();
		await screen.getByRole('article').nth(1).click();
		await expect.element(screen.getByText('1 selected')).toBeVisible();
		// The box itself must not count twice.
		await screen.getByRole('article').nth(1).getByRole('checkbox').click();
		await expect.element(screen.getByText('0 selected')).toBeVisible();
	});
});

describe('the search', () => {
	const field = (screen: Awaited<ReturnType<typeof open>>) =>
		screen.getByRole('searchbox', { name: 'Search the mails' });
	const went = () => mocks.goto.mock.lastCall?.[0] as string | undefined;

	it('turns the line into chips, everywhere, and keeps the focus', async () => {
		const screen = await open();
		await field(screen).fill('from:agence visite');
		await userEvent.keyboard('{Enter}');
		expect(went()).toBe('/inbox?q=visite&by=agence&in=everywhere');
		await expect.element(field(screen)).toHaveValue('');
		await expect.element(field(screen)).toHaveFocus();
	});

	it('names the chips, and removes them', async () => {
		const screen = await open('?q=visite&by=agence&in=everywhere');
		const chips = screen.getByRole('list', { name: 'Active filters' });
		await expect.element(chips).toMatchTextContent(/Everywhere.*From agence.*“visite”/s);
		await screen.getByRole('button', { name: 'Remove the filter “visite”' }).click();
		expect(went()).toBe('/inbox?by=agence&in=everywhere');
	});

	it('asks the server for the texts', async () => {
		await open('?q=visite&by=agence&in=everywhere');
		const query: unknown = expect.objectContaining({ text: ['visite'], from: ['agence'] });
		expect(mocks.get).toHaveBeenCalledWith('/api/v1/mails', { params: { query } });
	});

	it('says what it does not understand, keeps the line, and leaves the list alone', async () => {
		const screen = await open();
		await field(screen).fill('devis before:yesterday');
		await userEvent.keyboard('{Enter}');
		await expect.element(screen.getByRole('alert')).toMatchTextContent(/“yesterday” is not a day/);
		await expect.element(field(screen)).toHaveValue('devis before:yesterday');
		expect(mocks.goto).not.toHaveBeenCalled();
		await userEvent.keyboard('2');
		await expect.element(screen.getByRole('alert')).not.toBeInTheDocument();
	});

	it('goes nowhere for what is there already, or for nothing', async () => {
		const screen = await open('?q=visite&in=everywhere');
		await field(screen).fill('VISITE');
		await userEvent.keyboard('{Enter}');
		await expect.element(field(screen)).toHaveValue('');
		await userEvent.keyboard('{Enter}');
		expect(mocks.goto).not.toHaveBeenCalled();
	});

	it('knows the tags and folders of the user', async () => {
		const screen = await open();
		await field(screen).fill('tag:work in:maison compte:example.org');
		await userEvent.keyboard('{Enter}');
		expect(went()).toBe('/inbox?in=folders&folder=1%3AMaison&tag=work&account=2');
	});

	it('is reached with / from the list and from the open mail, and left with Escape', async () => {
		const screen = await open('?mail=1000');
		rows()[0].focus();
		await userEvent.keyboard('/');
		await expect.element(field(screen)).toHaveFocus();
		await expect.element(field(screen)).toHaveValue('');
		await userEvent.keyboard('{Escape}');
		expect(focused()).toBe(0);
		// The focus on nothing, as after a press on the text of the mail.
		(document.activeElement as HTMLElement).blur();
		await userEvent.keyboard('/');
		await expect.element(field(screen)).toHaveFocus();
	});

	it('leaves / to who types it, and to a panel', async () => {
		const screen = await open();
		await field(screen).fill('a');
		await userEvent.keyboard('/b');
		await expect.element(field(screen)).toHaveValue('a/b');
		await screen.getByRole('button', { name: 'Filters' }).click();
		await expect.element(screen.getByRole('dialog')).toBeVisible();
		await userEvent.keyboard('/');
		await expect.element(field(screen)).not.toHaveFocus();
	});

	it('does not take / with a modifier, nor during a selection', async () => {
		const screen = await open();
		rows()[0].focus();
		for (const modifier of ['Control', 'Alt', 'Meta']) {
			await userEvent.keyboard(`{${modifier}>}/{/${modifier}}`);
			expect(focused(), modifier).toBe(0);
		}
		await userEvent.keyboard('x/');
		expect(focused()).toBe(0);
		// It stays: without it, the rows would move under the pointer.
		await expect.element(field(screen)).toBeVisible();
	});

	it('does not take / from a dialog, a menu, nor behind an open mail', async () => {
		const screen = await open('?mail=1000');
		/** Whether `/` pressed there is taken. */
		const taken = (from: Element) => {
			const event = new KeyboardEvent('keydown', { key: '/', bubbles: true, cancelable: true });
			from.dispatchEvent(event);
			return event.defaultPrevented;
		};
		expect(taken(document.body)).toBe(true);
		await userEvent.keyboard('{Escape}?');
		await expect.element(screen.getByRole('dialog')).toBeVisible();
		expect(taken(screen.getByRole('dialog').element())).toBe(false);
		await userEvent.keyboard('{Escape}');
		await expect.element(screen.getByRole('dialog')).not.toBeInTheDocument();
		await screen.getByRole('button', { name: 'More actions' }).last().click();
		await expect.element(screen.getByRole('menu')).toBeVisible();
		expect(taken(screen.getByRole('menu').element())).toBe(false);
		await userEvent.keyboard('{Escape}');
		await expect.element(screen.getByRole('menu')).not.toBeInTheDocument();
		// One pane: the list is not on screen.
		await browser.viewport(800, 800);
		await expect.element(screen.getByRole('article').first()).not.toBeInTheDocument();
		expect(taken(document.body)).toBe(false);
	});

	it('closes the keyboard of a touch screen, to show the results', async () => {
		Object.defineProperty(hovers, 'current', { value: false, configurable: true });
		try {
			const screen = await open();
			await field(screen).fill('visite');
			await userEvent.keyboard('{Enter}');
			expect(went()).toBe('/inbox?q=visite&in=everywhere');
			await expect.element(field(screen)).not.toHaveFocus();
		} finally {
			Reflect.deleteProperty(hovers, 'current');
		}
	});

	it('leaves with the first mails on a phone, and stays in sight on a computer', async () => {
		const screen = await open();
		const inBar = () => field(screen).element().closest('.top') !== null;
		expect(inBar()).toBe(true);
		await field(screen).fill('visite');
		await browser.viewport(390, 800);
		await vi.waitFor(() => expect(inBar()).toBe(false));
		await expect.element(field(screen)).toHaveValue('visite');
	});

	it.each([
		['/api/v1/tags', 'tag:work', /tags are not/, '/inbox?tag=work'],
		['/api/v1/accounts', 'compte:example.org', /accounts are not/, '/inbox?account=2'],
		['/api/v1/folders', 'in:maison', /folders are not/, '/inbox?in=folders&folder=1%3AMaison']
	])('loads again what it misses, and then finds it: %s', async (missing, typed, said, address) => {
		const read = mocks.get.getMockImplementation()!;
		mocks.get.mockImplementation((path: string, ...rest: unknown[]) =>
			path === missing ? answer(undefined, 500) : (read(path, ...rest) as unknown)
		);
		const screen = await open();
		await field(screen).fill(typed);
		mocks.get.mockImplementation(read);
		await userEvent.keyboard('{Enter}');
		await expect.element(screen.getByRole('alert')).toMatchTextContent(said);
		await vi.waitFor(async () => {
			await userEvent.keyboard('{Enter}');
			expect(went()).toBe(address);
		});
	});

	it('lets Escape leave it when nothing is found', async () => {
		app.arrive('?q=nothing');
		const screen = await render(Page);
		await expect.element(screen.getByText('No mail matches these filters.')).toBeVisible();
		await field(screen).click();
		await userEvent.keyboard('{Escape}');
		await expect.element(field(screen)).not.toHaveFocus();
	});

	it('explains its operators', async () => {
		const screen = await open();
		await screen.getByRole('button', { name: 'Search help' }).click();
		const help = screen.getByRole('dialog', { name: 'Search help' });
		await expect
			.element(help)
			.toMatchTextContent(
				/from:agency.*tag:work.*in:archive.*is:unread.*after:24\/12.*before:24\/12.*account:ann/s
			);
	});
});

describe('the keyboard', () => {
	it('goes from mail to mail, with one stop for Tab', async () => {
		await open();
		await vi.waitFor(() => expect(focused()).toBe(0));
		await userEvent.keyboard('jj{ArrowDown}k');
		expect(focused()).toBe(2);
		expect(rows().filter((row) => row.tabIndex === 0)).toEqual([rows()[2]]);
		await userEvent.keyboard('{Control>}j{/Control}');
		expect(focused()).toBe(2);
	});

	it('marks the selection when there is one', async () => {
		await open();
		await vi.waitFor(() => expect(focused()).toBe(0));
		await userEvent.keyboard('xjxju');
		expect(mocks.put).not.toHaveBeenCalled();
		expect(mocks.post.mock.lastCall?.[1]).toEqual({ body: { ids: [1000, 999], read: true } });
	});

	it('takes the focus from nothing, on arrival or after leaving the list', async () => {
		const other = document.createElement('button');
		document.body.append(other);
		try {
			other.focus();
			const screen = await open();
			await new Promise((done) => setTimeout(done, 100));
			expect(document.activeElement).toBe(other);
			rows()[0].focus();
			other.focus();
			await new Promise((done) => setTimeout(done, 50));
			other.blur();
			mails = [{ ...mails[1], id: 2000, subject: 'Just arrived' }, ...mails];
			say('mails_changed');
			await expect.element(screen.getByText('Just arrived')).toBeVisible();
			expect(document.activeElement).toBe(document.body);
		} finally {
			other.remove();
		}
	});

	it('does not take the focus on a phone', async () => {
		await browser.viewport(390, 800);
		await open();
		await new Promise((done) => setTimeout(done, 100));
		expect(document.activeElement).toBe(document.body);
	});

	it('selects, marks and leaves', async () => {
		const screen = await open();
		await vi.waitFor(() => expect(focused()).toBe(0));
		await userEvent.keyboard('u');
		expect(mocks.put).toHaveBeenCalledTimes(1);
		await userEvent.keyboard('jx');
		await expect.element(screen.getByText('1 selected')).toBeVisible();
		await userEvent.keyboard('{Escape}');
		await expect.element(screen.getByText('1 selected')).not.toBeInTheDocument();
		expect(focused()).toBe(1);
		await userEvent.keyboard('?');
		await expect.element(screen.getByRole('dialog', { name: 'Keyboard shortcuts' })).toBeVisible();
		await expect.element(screen.getByText('Lock or unlock')).toBeVisible();
		await expect.element(screen.getByText('Mute or unmute the conversation')).toBeVisible();
		await expect.element(screen.getByText('Change the tag of the open mail')).toBeVisible();
	});

	it('stays in the list when its mail leaves it', async () => {
		await open('?is=unread');
		await vi.waitFor(() => expect(focused()).toBe(0));
		await userEvent.keyboard('j');
		const gone = rows()[1];
		await userEvent.keyboard('u');
		await vi.waitFor(() => expect(gone.isConnected).toBe(false));
		await vi.waitFor(() => expect(focused()).toBe(1));
	});

	it('acts on the mail that has the focus when another arrives above', async () => {
		const screen = await open();
		await vi.waitFor(() => expect(focused()).toBe(0));
		mails = [{ ...mails[1], id: 2000, subject: 'Just arrived' }, ...mails];
		say('mails_changed');
		await expect.element(screen.getByText('Just arrived')).toBeVisible();
		expect(focused()).toBe(1);
		await userEvent.keyboard('u');
		expect(mocks.put.mock.lastCall?.[1]).toMatchObject({ params: { path: { id: 1000 } } });
	});

	it('acts on the mail that has the focus when one above leaves', async () => {
		let settle = () => {};
		mocks.put.mockImplementationOnce(
			() =>
				new Promise((done) => {
					settle = () => done({ response: { status: 204, ok: true } });
				})
		);
		await open('?is=unread');
		await vi.waitFor(() => expect(focused()).toBe(0));
		await userEvent.keyboard('uj');
		const [first, second] = rows();
		settle();
		await vi.waitFor(() => expect(first.isConnected).toBe(false));
		expect(document.activeElement).toBe(second);
		await userEvent.keyboard('u');
		expect(mocks.put.mock.lastCall?.[1]).toMatchObject({ params: { path: { id: 999 } } });
	});

	it('keeps the focus when the control that had it goes', async () => {
		const screen = await open();
		await vi.waitFor(() => expect(focused()).toBe(0));
		// The checkbox of a row, then Escape.
		await userEvent.keyboard('jx');
		await screen.getByRole('article').nth(1).getByRole('checkbox').click();
		await userEvent.keyboard('{Escape}');
		await vi.waitFor(() => expect(focused()).toBe(1));
		// The button that starts the selection, from the keyboard.
		(screen.getByRole('button', { name: 'Select', exact: true }).element() as HTMLElement).focus();
		await userEvent.keyboard('{Enter}');
		await vi.waitFor(() => expect(focused()).toBe(1));
	});
});

it('names a row by its subject too', async () => {
	const screen = await open();
	await expect
		.element(screen.getByRole('article', { name: /Agence Lumière.*Visite de mardi/s }).first())
		.toBeVisible();
});

it('takes a typed date once it makes sense', async () => {
	const screen = await open('?from=2026-12-01');
	await screen.getByRole('button', { name: 'Filters' }).click();
	const to = screen.getByLabelText('To', { exact: true });
	const field = to.element() as HTMLInputElement;
	field.focus();
	// What Chromium says while 2026 is typed.
	for (const day of ['0002-12-31', '0020-12-31', '0202-12-31']) {
		field.value = day;
		field.dispatchEvent(new Event('change', { bubbles: true }));
	}
	expect(mocks.goto).not.toHaveBeenCalled();
	field.value = '2026-12-31';
	field.dispatchEvent(new Event('change', { bubbles: true }));
	expect(mocks.goto).toHaveBeenCalledExactlyOnceWith('/inbox?from=2026-12-01&to=2026-12-31', {
		reset: false
	});
	field.value = '0202-12-31';
	field.blur();
	expect(mocks.goto).toHaveBeenCalledTimes(1);
	expect(field.value).toBe('');
});

describe('two panes', () => {
	const separator = () => browser.getByRole('separator', { name: 'Width of the list' });
	const listWidth = () => document.getElementById('mail-list')!.getBoundingClientRect().width;
	/** What the separator says, and what the list measures. */
	async function expectWidth(width: number) {
		await expect.element(separator()).toHaveAttribute('aria-valuenow', String(width));
		expect(listWidth()).toBe(width);
	}

	it('says to choose a mail beside the list', async () => {
		await browser.viewport(900, 800);
		const screen = await open();
		await expect.element(screen.getByText('Choose a mail to read it.')).toBeVisible();
		await expect.element(separator()).toHaveAttribute('aria-controls', 'mail-list');
		await expect.element(separator()).toHaveAttribute('aria-orientation', 'vertical');
		await expect.element(separator()).toHaveAttribute('tabindex', '0');
		await expect.element(separator()).toHaveAttribute('aria-valuemin', '320');
		await expect.element(separator()).toHaveAttribute('aria-valuemax', '450');
		await expectWidth(410);
	});

	it('has one pane below 900 px, and keeps its list when the window changes', async () => {
		await browser.viewport(899, 800);
		const screen = await open();
		await expect.element(separator()).not.toBeInTheDocument();
		await expect.element(screen.getByText('Choose a mail to read it.')).not.toBeInTheDocument();
		await browser.viewport(1100, 800);
		await expect.element(separator()).toBeVisible();
		expect(mailRequests()).toBe(1);
	});

	it('moves the separator with the keys, between its limits', async () => {
		await open();
		(separator().element() as HTMLElement).focus();
		await userEvent.keyboard('{ArrowRight}');
		await expectWidth(426);
		await userEvent.keyboard('{ArrowLeft}{ArrowLeft}');
		await expectWidth(394);
		await userEvent.keyboard('{Home}');
		await expectWidth(320);
		await userEvent.keyboard('{ArrowLeft}');
		await expectWidth(320);
		await userEvent.keyboard('{End}');
		await expectWidth(550);
		await userEvent.keyboard('{ArrowRight}');
		await expectWidth(550);
		// Those of the browser, such as going back.
		await userEvent.keyboard('{Alt>}{ArrowLeft}{/Alt}');
		await expectWidth(550);
	});

	it.each([
		[0, 450],
		[2, 410]
	])('follows the pointer held by button %i to %i px', async (button, width) => {
		await open();
		const line = separator().element() as HTMLElement;
		// An invented pointer cannot be captured.
		line.setPointerCapture = () => {};
		const at = (type: string, clientX: number) =>
			line.dispatchEvent(new PointerEvent(type, { button, clientX, pointerId: 1, bubbles: true }));
		at('pointerdown', 410);
		at('pointermove', 450);
		at('lostpointercapture', 450);
		await expectWidth(width);
	});

	it('returns to 410 px on a double click', async () => {
		await open();
		(separator().element() as HTMLElement).focus();
		await userEvent.keyboard('{End}');
		await separator().dblClick();
		await expectWidth(410);
		expect(localStorage.getItem('unified-mailbox.list-width')).toBe('410');
	});

	it('keeps the chosen width, whatever the window allows for a while', async () => {
		await browser.viewport(1600, 800);
		const first = await open();
		(separator().element() as HTMLElement).focus();
		await userEvent.keyboard('{End}');
		await expectWidth(800);
		await browser.viewport(1000, 800);
		await expectWidth(500);
		await first.unmount();
		await browser.viewport(1600, 800);
		await open();
		await expectWidth(800);
	});
});

describe('opening a mail', () => {
	const goBack = vi.fn((by?: number) => app.go(by!));
	const subject = () => browser.getByRole('heading', { level: 1 }).last();
	const back = () => browser.getByRole('button', { name: 'Back' });
	const row = (at: number) => browser.getByRole('article').nth(at);
	const open1 = () => document.querySelector('article[aria-current="true"]');
	const address = () => app.page.url.search;
	const factsRequests = () =>
		mocks.get.mock.calls.filter(([path]) => path === '/api/v1/mails/{id}').length;

	beforeEach(() => {
		mocks.goto.mockImplementation(app.navigate);
		goBack.mockClear();
		vi.spyOn(history, 'go').mockImplementation(goBack);
	});
	afterEach(() => vi.restoreAllMocks());

	async function reading(search = '') {
		const screen = await open(search);
		await vi.waitFor(() => expect(focused()).toBe(0));
		return screen;
	}

	it('opens a row with a click, beside the list, which keeps the focus', async () => {
		await reading('?is=unread');
		await row(1).click();
		expect(address()).toBe('?is=unread&mail=999');
		expect(app.entries).toHaveLength(2);
		await expect.element(subject()).toHaveTextContent('Photos du week-end');
		await expect.element(row(1)).toHaveAttribute('aria-current', 'true');
		expect(document.querySelectorAll('[aria-current="true"]')).toHaveLength(1);
		expect(focused()).toBe(1);
		await expect.element(row(0)).toBeVisible();
	});

	it.each(['{Enter}', 'o'])('opens with %s, and moves to the subject', async (key) => {
		await reading();
		await userEvent.keyboard(`j${key}`);
		expect(address()).toBe('?mail=999');
		await expect.element(subject()).toHaveFocus();
	});

	it('leaves Enter to a button of the row', async () => {
		await reading();
		const button = document.querySelector<HTMLButtonElement>(
			'article button[aria-label="Mark as read"]'
		)!;
		button.focus();
		await userEvent.keyboard('{Enter}');
		expect(address()).toBe('');
		expect(mocks.put).toHaveBeenCalledTimes(1);
		await row(1).hover();
		await row(1).getByRole('button', { name: 'Mark as read' }).click();
		expect(address()).toBe('');
	});

	it('opens nothing while mails are selected', async () => {
		const screen = await reading();
		await screen.getByRole('button', { name: 'Select', exact: true }).click();
		await row(1).click();
		await userEvent.keyboard('{Enter}o');
		expect(address()).toBe('');
	});

	it('goes to other mails in one entry of the history', async () => {
		await reading();
		await row(0).click();
		await userEvent.keyboard('j');
		expect(address()).toBe('?mail=999');
		await expect.element(subject()).toHaveTextContent('Photos du week-end');
		await userEvent.keyboard('jk');
		await row(3).click();
		expect(address()).toBe('?mail=996');
		expect(app.entries).toHaveLength(2);
		expect(app.page.state).toEqual({ aboveList: 1 });
	});

	describe('while a mail is on its way', () => {
		/** Each address asked for shows once `arrive` is called, as on a slow computer. */
		let waiting: (() => void)[];
		const arrive = () => waiting.shift()!();
		const slowly = () => {
			waiting = [];
			mocks.goto.mockImplementation(async (...asked: Parameters<typeof app.navigate>) => {
				await new Promise<void>((done) => waiting.push(done));
				await app.navigate(...asked);
			});
		};
		async function arriveAll() {
			while (waiting.length > 0) {
				arrive();
				// The next one is asked for once this one shows.
				await new Promise((done) => setTimeout(done, 50));
			}
		}

		it('loses no key pressed right after the click', async () => {
			await reading();
			slowly();
			await row(0).click();
			await userEvent.keyboard('jj');
			expect(focused()).toBe(2);
			await arriveAll();
			expect(address()).toBe('?mail=998');
			expect(focused()).toBe(2);
			// One entry still: Back returns to the list.
			expect(app.entries).toHaveLength(2);
			expect(app.page.state).toEqual({ aboveList: 1 });
			await userEvent.keyboard('j');
			await arriveAll();
			// The spam between the two is hidden.
			expect(address()).toBe('?mail=996');
		});

		it('keeps the row of a key when the mail before it arrives', async () => {
			await reading();
			slowly();
			await row(0).click();
			await userEvent.keyboard('j');
			arrive();
			await vi.waitFor(() => expect(address()).toBe('?mail=1000'));
			await userEvent.keyboard('j');
			await arriveAll();
			expect(address()).toBe('?mail=998');
		});

		it('counts each key pressed in the open mail', async () => {
			await reading();
			await userEvent.keyboard('{Enter}');
			await expect.element(subject()).toHaveFocus();
			slowly();
			(subject().element() as HTMLElement).focus();
			for (let i = 0; i < 2; i++) {
				subject()
					.element()
					.dispatchEvent(
						new KeyboardEvent('keydown', { key: 'j', bubbles: true, cancelable: true })
					);
			}
			await arriveAll();
			expect(address()).toBe('?mail=998');
		});

		it('comes back to the mail it was leaving', async () => {
			await reading();
			await row(1).click();
			slowly();
			await userEvent.keyboard('jk');
			await arriveAll();
			expect(address()).toBe('?mail=999');
			expect(focused()).toBe(1);
		});

		it('moves to the subject when Enter asks for the mail on its way', async () => {
			await reading();
			await row(0).click();
			slowly();
			await userEvent.keyboard('j{Enter}');
			await arriveAll();
			expect(address()).toBe('?mail=999');
			await expect.element(subject()).toHaveTextContent('Photos du week-end');
			await expect.element(subject()).toHaveFocus();
		});

		it('leaves the focus on the row of the key that followed Enter', async () => {
			await reading();
			slowly();
			await userEvent.keyboard('{Enter}j');
			expect(focused()).toBe(1);
			await arriveAll();
			expect(address()).toBe('?mail=999');
			await expect.element(subject()).toHaveTextContent('Photos du week-end');
			expect(focused()).toBe(1);
		});

		it('leaves the screen to what took it meanwhile', async () => {
			await reading();
			await row(0).click();
			slowly();
			// Another navigation wins: the one of the first key ends without its mail.
			mocks.goto.mockImplementation(() => new Promise<void>((done) => waiting.push(done)));
			mocks.goto.mockClear();
			await userEvent.keyboard('jj');
			app.arrive('?is=unread');
			await arriveAll();
			expect(mocks.goto).toHaveBeenCalledTimes(1);
			expect(address()).toBe('?is=unread');
		});

		/** The mails sent to the archive, in order. */
		const archived = () =>
			(mocks.post.mock.calls as [string, { body: { ids: number[]; to: string } }][])
				.filter(([path, { body }]) => path === '/api/v1/mails/move' && body.to === 'archive')
				.map(([, { body }]) => body.ids);
		/** Keys that reach the open mail, wherever the focus went. */
		const inMail = async (...keys: string[]) => {
			for (const key of keys) {
				subject()
					.element()
					.dispatchEvent(new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true }));
				// Two presses are never of the same instant.
				await new Promise((done) => setTimeout(done));
			}
		};

		it.each([
			['the list', 'je', [[999]], '?mail=998'],
			['the list', 'ee', [[1000], [999]], '?mail=998'],
			['the open mail', 'je', [[999]], '?mail=998'],
			['the open mail', 'ee', [[1000], [999]], '?mail=998']
		] as const)('from %s, %s moves the mail asked for, then opens the next', async (...asked) => {
			const [from, keys, ids, end] = asked;
			await reading();
			await row(0).click();
			await expect
				.element(subject())
				.toHaveTextContent('Visite de mardi : confirmez avant ce soir');
			slowly();
			if (from === 'the list') await userEvent.keyboard(keys);
			else await inMail(...keys);
			await vi.waitFor(() => expect(archived()).toEqual(ids));
			await arriveAll();
			expect(address()).toBe(end);
			await vi.waitFor(() => expect(rows()[focused()]?.dataset.id).toBe('998'));
		});

		it('leaves the open mail there when its button is pressed', async () => {
			await reading();
			await row(0).click();
			await expect
				.element(subject())
				.toHaveTextContent('Visite de mardi : confirmez avant ce soir');
			slowly();
			await userEvent.keyboard('jj');
			await browser.getByRole('region').last().getByRole('button', { name: 'Archive' }).click();
			await vi.waitFor(() => expect(archived()).toEqual([[1000]]));
			await arriveAll();
			// The mail asked for opens all the same.
			expect(address()).toBe('?mail=998');
		});

		it('marks the mail asked for, not the one it leaves', async () => {
			await reading();
			await row(0).click();
			await expect
				.element(subject())
				.toHaveTextContent('Visite de mardi : confirmez avant ce soir');
			slowly();
			await inMail('j', 'u');
			const marked = () =>
				mocks.put.mock.calls.map(
					([, asked]) => (asked as { params: { path: { id: number } } }).params.path.id
				);
			await vi.waitFor(() => expect(marked()).toEqual([999]));
			await arriveAll();
		});

		it('opens no list of tags for the mail it leaves', async () => {
			await reading();
			await row(0).click();
			await expect
				.element(subject())
				.toHaveTextContent('Visite de mardi : confirmez avant ce soir');
			slowly();
			// Come back to, it is loaded again all the same.
			await inMail('j', 'l', 'k', 'l');
			await new Promise((done) => setTimeout(done, 100));
			expect(browser.getByRole('menuitemradio').elements()).toHaveLength(0);
			await arriveAll();
			await expect
				.element(subject())
				.toHaveTextContent('Visite de mardi : confirmez avant ce soir');
			expect(address()).toBe('?mail=1000');
			await vi.waitFor(async () => {
				await inMail('l');
				expect(browser.getByRole('menuitemradio').elements()).not.toHaveLength(0);
			});
		});

		it('keeps the mail asked for in the list when a key takes it out of the filter', async () => {
			await reading('?is=unread');
			const next = rows()[2].dataset.id;
			await row(0).click();
			slowly();
			await userEvent.keyboard('ju');
			await vi.waitFor(() => expect(mocks.put).toHaveBeenCalledTimes(1));
			await new Promise((done) => setTimeout(done, 50));
			expect(rows()[focused()].dataset.id).toBe('999');
			await userEvent.keyboard('e');
			await vi.waitFor(() => expect(archived()).toEqual([[999]]));
			await arriveAll();
			expect(address()).toBe(`?is=unread&mail=${next}`);
		});

		it('sends the key that follows a selection to the mail it opens', async () => {
			await reading();
			const ids = rows().map((one) => Number(one.dataset.id));
			await row(2).click();
			await expect.element(row(2)).toHaveAttribute('aria-current', 'true');
			await userEvent.keyboard('x');
			await row(0).click();
			slowly();
			await userEvent.keyboard('e');
			await vi.waitFor(() => expect(archived()).toEqual([[ids[0], ids[2]]]));
			await vi.waitFor(() => expect(rows()[focused()]?.dataset.id).toBe(String(ids[3])));
			await userEvent.keyboard('e');
			await vi.waitFor(() => expect(archived()[1]).toEqual([ids[3]]));
			await arriveAll();
			expect(address()).toBe(`?mail=${ids[4]}`);
		});

		it('closes on a phone the mail archived before it is there', async () => {
			await browser.viewport(390, 800);
			await open();
			slowly();
			await row(0).click();
			(row(0).element() as HTMLElement).focus();
			await userEvent.keyboard('e');
			await vi.waitFor(() => expect(archived()).toEqual([[1000]]));
			await arriveAll();
			await vi.waitFor(() => expect(address()).toBe(''));
			expect(goBack).toHaveBeenCalledTimes(1);
		});

		it('closes all the same when j follows Escape', async () => {
			await reading();
			slowly();
			await row(0).click();
			await userEvent.keyboard('{Escape}j');
			await arriveAll();
			await vi.waitFor(() => expect(address()).toBe(''));
			await vi.waitFor(() => expect(focused()).toBe(1));
		});

		it('leaves the focus in the search opened after Escape', async () => {
			await reading();
			slowly();
			await row(0).click();
			await userEvent.keyboard('{Escape}/');
			await arriveAll();
			await vi.waitFor(() => expect(address()).toBe(''));
			await new Promise((done) => setTimeout(done, 50));
			await userEvent.keyboard('e');
			expect(document.activeElement).toBeInstanceOf(HTMLInputElement);
			expect(archived()).toEqual([]);
		});

		it.each(['the list', 'nothing'])(
			'takes Escape right after the first click, the focus on %s',
			async (where) => {
				await reading();
				slowly();
				await row(1).click();
				if (where === 'nothing') (document.activeElement as HTMLElement).blur();
				await userEvent.keyboard('{Escape}');
				await arriveAll();
				await vi.waitFor(() => expect(address()).toBe(''));
				expect(goBack).toHaveBeenCalledTimes(1);
				await vi.waitFor(() => expect(focused()).toBe(1));
			}
		);

		it('opens the mail clicked after an Escape', async () => {
			await reading();
			slowly();
			await row(0).click();
			await userEvent.keyboard('{Escape}');
			await row(2).click();
			await arriveAll();
			await new Promise((done) => setTimeout(done, 50));
			expect(address()).toBe('?mail=998');
			expect(goBack).not.toHaveBeenCalled();
		});
	});

	it('closes with Escape, after the selection, and gives the focus back', async () => {
		await reading();
		await userEvent.keyboard('j{Enter}');
		await expect.element(subject()).toHaveFocus();
		(row(1).element() as HTMLElement).focus();
		await userEvent.keyboard('x{Escape}');
		expect(address()).toBe('?mail=999');
		await userEvent.keyboard('{Escape}');
		expect(goBack).toHaveBeenCalledTimes(1);
		expect(address()).toBe('');
		await vi.waitFor(() => expect(focused()).toBe(1));
		await expect.element(browser.getByText('Choose a mail to read it.')).toBeVisible();
		expect(open1()).toBeNull();
	});

	const mail = (name: RegExp) =>
		browser.getByRole('list', { name: 'Conversation, 4 mails' }).getByRole('button', { name });

	it('opens a mail of the conversation, and Back returns to the one before', async () => {
		mails = threadMails(mails);
		await reading();
		await row(1).click();
		await mail(/^You/).click();
		expect(address()).toBe(`?mail=${THREAD[1]}`);
		await expect.element(subject()).toHaveFocus();
		await mail(/Archive/).click();
		expect(address()).toBe(`?mail=${THREAD[0]}`);
		expect(app.entries).toHaveLength(4);
		app.back();
		await expect.element(mail(/Archive/)).toBeVisible();
		expect(address()).toBe(`?mail=${THREAD[1]}`);
	});

	it('closes over every mail opened from the conversation', async () => {
		mails = threadMails(mails);
		await browser.viewport(800, 700);
		await reading();
		await row(1).click();
		await mail(/^You/).click();
		await expect.element(mail(/Archive/)).toBeVisible();
		await back().click();
		expect(goBack.mock.calls).toEqual([[-2]]);
		expect(address()).toBe('');
		expect(app.entries).toHaveLength(1);
	});

	it('closes to the list a conversation opened by its address', async () => {
		mails = threadMails(mails);
		await open('?is=unread&mail=999');
		await mail(/^You/).click();
		await mail(/Archive/).click();
		expect(app.entries).toHaveLength(3);
		await expect.element(mail(/^You/)).toBeVisible();
		await userEvent.keyboard('{Escape}');
		expect(goBack.mock.calls).toEqual([[-2]]);
		// Back then leaves the inbox, as before.
		await vi.waitFor(() => expect(address()).toBe('?is=unread'));
		expect(app.entries).toHaveLength(1);
	});

	it('closed while a mail of the conversation opens, still goes back to the list', async () => {
		mails = threadMails(mails);
		await reading();
		await row(1).click();
		await expect.element(mail(/^You/)).toBeVisible();
		mocks.goto.mockImplementationOnce(async (...asked: Parameters<typeof app.navigate>) => {
			await new Promise((done) => setTimeout(done, 100));
			await app.navigate(...asked);
		});
		(mail(/^You/).element() as HTMLElement).click();
		await userEvent.keyboard('{Escape}{Escape}');
		await vi.waitFor(() => expect(goBack.mock.calls).toEqual([[-2]]));
		expect(app.entries).toHaveLength(1);
		expect(address()).toBe('');
	});

	it('goes on from the conversation to a mail of the list, then closes over all', async () => {
		mails = threadMails(mails);
		await reading();
		await row(1).click();
		await mail(/^You/).click();
		await row(3).click();
		expect(address()).toBe('?mail=996');
		await userEvent.keyboard('{Escape}');
		expect(goBack.mock.calls).toEqual([[-2]]);
		expect(app.entries).toHaveLength(1);
	});

	const conversations = () =>
		mocks.get.mock.calls.filter(([path]) => path === '/api/v1/mails/{id}/conversation').length;

	it('asks for the conversation again when the same mail opens, or the stream connects', async () => {
		await reading();
		await row(1).click();
		await vi.waitFor(() => expect(conversations()).toBe(1));
		await userEvent.keyboard('{Escape}');
		await row(1).click();
		await vi.waitFor(() => expect(conversations()).toBe(2));
		mocks.listeners.forEach((one) => one.onConnect());
		await vi.waitFor(() => expect(conversations()).toBe(3));
	});

	it.each([
		[404, 0],
		[500, 1]
	])('after a %i for the conversation, shows %i message', async (status, shown) => {
		const get = mocks.get.getMockImplementation() as (...asked: unknown[]) => unknown;
		mocks.get.mockImplementation((path: string, ...rest: unknown[]) =>
			path === '/api/v1/mails/{id}/conversation' ? answer(undefined, status) : get(path, ...rest)
		);
		await open('?mail=999');
		await vi.waitFor(() => expect(conversations()).toBe(1));
		await expect.element(subject()).toHaveTextContent('Photos du week-end');
		await new Promise((done) => setTimeout(done, 100));
		expect(browser.getByText('The conversation could not be loaded.').all()).toHaveLength(shown);
	});

	it('reads the conversation again when the mails change', async () => {
		await open('?mail=999');
		await expect.element(subject()).toHaveTextContent('Photos du week-end');
		await expect.element(browser.getByText('Conversation, 4 mails')).not.toBeInTheDocument();
		mails = threadMails(mails);
		say('mails_changed');
		await expect.element(browser.getByText('Conversation, 4 mails')).toBeVisible();
	});

	it('replaces the address to close a mail the list did not open', async () => {
		await open('?is=unread&mail=999');
		// The open mail's own row takes the focus.
		await vi.waitFor(() => expect(focused()).toBe(1));
		await userEvent.keyboard('{Escape}');
		expect(goBack).not.toHaveBeenCalled();
		expect(address()).toBe('?is=unread');
		expect(app.entries).toHaveLength(1);
	});

	it.each(['mail=0', 'mail=abc'])('ignores %s in an address', async (search) => {
		await reading(`?${search}`);
		await expect.element(browser.getByText('Choose a mail to read it.')).toBeVisible();
		expect(factsRequests()).toBe(0);
	});

	it('takes the keys from the mail too, the arrows left to it', async () => {
		await reading();
		await userEvent.keyboard('{Enter}');
		await expect.element(subject()).toHaveFocus();
		await userEvent.keyboard('{ArrowDown}');
		expect(address()).toBe('?mail=1000');
		await userEvent.keyboard('j');
		expect(address()).toBe('?mail=999');
		await vi.waitFor(() => expect(focused()).toBe(1));
		(subject().element() as HTMLElement).focus();
		await userEvent.keyboard('k');
		expect(address()).toBe('?mail=1000');
		(subject().element() as HTMLElement).focus();
		await userEvent.keyboard('?');
		const help = browser.getByRole('dialog');
		await expect.element(help).toMatchTextContent(/Open the mail/);
		const lines = [...help.element().querySelectorAll('dl > div')].map((line) =>
			[...line.querySelectorAll('kbd, dd')].map((one) => one.textContent).join(' ')
		);
		expect(lines).toEqual(
			expect.arrayContaining([
				'e Archive',
				'# Del Move to trash',
				'! Spam',
				'i Move to inbox',
				'z Undo the last action'
			])
		);
		await userEvent.keyboard('{Escape}');
		await expect.element(browser.getByRole('dialog')).not.toBeInTheDocument();
		expect(address()).toBe('?mail=1000');
		(subject().element() as HTMLElement).focus();
		await userEvent.keyboard('u');
		expect(mocks.put).toHaveBeenLastCalledWith('/api/v1/mails/{id}/read', {
			params: { path: { id: 1000 } },
			body: { read: true }
		});
		(subject().element() as HTMLElement).focus();
		await userEvent.keyboard('{Escape}');
		expect(address()).toBe('');
	});

	it('keeps the open row once read under an unread filter', async () => {
		await reading('?is=unread');
		await row(1).click();
		const before = rows().length;
		await userEvent.keyboard('u');
		await vi.waitFor(() => expect(mocks.put).toHaveBeenCalled());
		mails = mails.map((mail) => (mail.id === 999 ? { ...mail, is_read: true } : mail));
		const asked = mailRequests();
		say('mails_changed');
		await vi.waitFor(() => expect(mailRequests()).toBeGreaterThan(asked), CHANGES_MS + 2000);
		await new Promise((done) => setTimeout(done, 100));
		expect(rows()).toHaveLength(before);
		await expect.element(row(1)).toHaveAttribute('aria-current', 'true');
	});

	it('reads the facts again when the mails change', async () => {
		await reading();
		await row(0).click();
		await expect.element(subject()).toMatchTextContent(/Visite de mardi/);
		mails[0] = { ...mails[0], subject: 'Renamed meanwhile' };
		say('mails_changed');
		await expect.element(subject()).toHaveTextContent('Renamed meanwhile');
	});

	it('keeps the mail open through a change of filter in two panes', async () => {
		await open('?is=unread&mail=999');
		await browser.getByRole('button', { name: 'Remove the filter Unread' }).click();
		expect(address()).toBe('?mail=999');
		await expect.element(subject()).toHaveTextContent('Photos du week-end');
	});

	it('takes the place of the list in one pane, and comes back to the same row', async () => {
		await browser.viewport(800, 700);
		const screen = await open();
		await row(2).click();
		await expect.element(subject()).toHaveFocus();
		await expect.element(screen.getByRole('feed')).not.toBeInTheDocument();
		await userEvent.keyboard('j');
		expect(address()).toBe('?mail=998');
		await back().click();
		expect(goBack).toHaveBeenCalledTimes(1);
		await vi.waitFor(() => expect(focused()).toBe(2));
		expect(mailRequests()).toBe(1);
	});

	it('closes the mail through a change of filter in one pane', async () => {
		await browser.viewport(800, 700);
		await open('?is=unread');
		await row(0).click();
		// The browser goes to other filters while the list is out of sight.
		await app.navigate('/inbox');
		await expect.element(browser.getByRole('feed')).toBeVisible();
		await expect.element(back()).not.toBeInTheDocument();
	});

	it('takes the focus to the subject of an address opened in one pane', async () => {
		await browser.viewport(800, 700);
		app.arrive('?mail=999');
		await render(Page);
		await expect.element(subject()).toHaveTextContent('Photos du week-end');
		await expect.element(subject()).toHaveFocus();
		await back().click();
		expect(goBack).not.toHaveBeenCalled();
		expect(address()).toBe('');
		await expect.element(browser.getByRole('feed')).toBeVisible();
	});
});

describe('the open mail and the list', () => {
	const subject = () => browser.getByRole('heading', { level: 1 }).last();
	const row = (at: number) => browser.getByRole('article').nth(at);
	const address = () => app.page.url.search;
	const toFocusNothing = () => (document.activeElement as HTMLElement).blur();
	const goBack = vi.fn((by?: number) => app.go(by!));

	beforeEach(() => {
		mocks.goto.mockImplementation(app.navigate);
		goBack.mockClear();
		vi.spyOn(history, 'go').mockImplementation(goBack);
	});
	afterEach(() => vi.restoreAllMocks());

	async function reading(search = '') {
		const screen = await open(search);
		await vi.waitFor(() => expect(focused()).toBeGreaterThanOrEqual(0));
		return screen;
	}

	it('turns no name round, and isolates what a row says', async () => {
		mails[0] = { ...mails[0], sender_name: 'Bank\u202e', subject: 'Subject\u202e' };
		mails[1] = { ...mails[1], sent: true, recipients: ['bob\u202e@example.net'] };
		await reading();
		const isolated = (at: number) =>
			[...rows()[at].querySelectorAll('bdi')].map((one) => one.textContent);
		expect(isolated(0).slice(0, 2)).toEqual(['Bank', 'Subject\u202e']);
		expect(isolated(1)[0]).toBe('bob@example.net');
		expect(rows()[1].querySelector('.who')!.textContent).toBe('To: bob@example.net');
	});

	it('moves the focus to the subject only for the openings that ask for it', async () => {
		await reading();
		await userEvent.keyboard('{Enter}');
		await expect.element(subject()).toHaveFocus();
		await userEvent.keyboard('{Escape}');
		await vi.waitFor(() => expect(focused()).toBe(0));
		await row(2).click();
		await expect.element(subject()).toMatchTextContent('Votre commande');
		expect(focused()).toBe(2);
		await row(1).click();
		await expect.element(subject()).toHaveTextContent('Photos du week-end');
		expect(focused()).toBe(1);
	});

	it('takes the keys once the focus is on nothing', async () => {
		await reading('?mail=999');
		toFocusNothing();
		await userEvent.keyboard('j');
		expect(address()).toBe('?mail=998');
		toFocusNothing();
		await userEvent.keyboard('?');
		await expect.element(browser.getByRole('dialog')).toBeVisible();
		// From a panel, a key is for the panel.
		await userEvent.keyboard('j');
		expect(address()).toBe('?mail=998');
		await userEvent.keyboard('{Escape}');
		await expect.element(browser.getByRole('dialog')).not.toBeInTheDocument();
		expect(address()).toBe('?mail=998');
		toFocusNothing();
		await userEvent.keyboard('{Escape}');
		expect(address()).toBe('');
	});

	it('leaves the keys of a field to the field', async () => {
		await reading('?mail=999');
		const field = document.createElement('input');
		document.body.append(field);
		try {
			field.focus();
			await userEvent.keyboard('j{Escape}');
			expect(address()).toBe('?mail=999');
		} finally {
			field.remove();
		}
	});

	it('takes no key on nothing without an open mail', async () => {
		await reading();
		toFocusNothing();
		await userEvent.keyboard('j?');
		expect(address()).toBe('');
		await expect.element(browser.getByRole('dialog')).not.toBeInTheDocument();
	});

	it('moves the focus to the subject when the window leaves no room for two panes', async () => {
		await reading();
		await row(1).click();
		expect(focused()).toBe(1);
		await browser.viewport(899, 800);
		await expect.element(subject()).toHaveFocus();
	});

	it('goes to the first row with j from a mail the list does not show', async () => {
		// No row is that of the open mail: the focus is left where it is.
		await open('?is=unread&mail=997');
		await expect.element(subject()).toMatchTextContent(/colis/);
		(subject().element() as HTMLElement).focus();
		await userEvent.keyboard('j');
		expect(address()).toBe('?is=unread&mail=1000');
	});

	it('keeps a choice of read while the mailbox has not taken it', async () => {
		let taken!: () => void;
		mocks.put.mockImplementation(
			() => new Promise((done) => (taken = () => done({ response: { ok: true } })))
		);
		await reading('?mail=1000');
		(subject().element() as HTMLElement).focus();
		await userEvent.keyboard('u');
		const unreadButton = browser
			.getByRole('region', { name: /Visite de mardi/ })
			.getByRole('button', { name: 'Mark as unread' });
		await expect.element(unreadButton).toBeVisible();
		mails[0] = { ...mails[0], subject: 'Visite de mardi, relu' };
		say('mails_changed');
		await expect.element(subject()).toHaveTextContent('Visite de mardi, relu');
		await expect.element(unreadButton).toBeVisible();
		taken();
	});
});

describe('what the page asks and passes on', () => {
	const subject = () => browser.getByRole('heading', { level: 1 }).last();
	const row = (at: number) => browser.getByRole('article').nth(at);
	const pane = () => document.querySelector<HTMLElement>('.reader')!;
	const asked = (path: string) => mocks.get.mock.calls.filter(([one]) => one === path).length;
	const goBack = vi.fn((by?: number) => app.go(by!));

	beforeEach(() => {
		mocks.goto.mockImplementation(app.navigate);
		goBack.mockClear();
		vi.spyOn(history, 'go').mockImplementation(goBack);
	});
	afterEach(() => vi.restoreAllMocks());

	/** The facts of every mail say that it can be shown formatted. */
	function formatted() {
		const get = mocks.get.getMockImplementation() as (
			path: string,
			options?: unknown
		) => Promise<{ data: object; response: unknown }>;
		mocks.get.mockImplementation((path: string, options: unknown) =>
			path === '/api/v1/mails/{id}'
				? get(path, options).then((got) => ({
						...got,
						data: { ...got.data, formatted: true }
					}))
				: get(path, options)
		);
	}

	it.each([
		[403, /only shown as text/],
		[404, /Missing from the mailbox\./],
		[409, /Missing from the mailbox\./]
	])('says what a %i to the view means', async (status, said) => {
		formatted();
		mocks.post.mockImplementation(() => answer(undefined, status));
		await open('?mail=999');
		await expect.element(browser.getByText(said)).toBeVisible();
		await expect.element(browser.getByText(/could not be loaded/)).not.toBeInTheDocument();
		expect(mocks.post).toHaveBeenCalledWith('/api/v1/mails/{id}/view', {
			params: { path: { id: 999 } }
		});
	});

	it('says that a mail is unknown when its facts answer 404', async () => {
		await open('?mail=1');
		await expect.element(subject()).toHaveTextContent('This mail no longer exists');
	});

	it('gives the reader the address of the account', async () => {
		await open('?mail=1000');
		await expect
			.element(browser.getByRole('definition').nth(1))
			.toMatchTextContent('ann@example.com');
	});

	it('marks with u a mail that the list does not show, and leaves once for two Escapes', async () => {
		await open('?is=unread&mail=997');
		await expect.element(subject()).toMatchTextContent(/colis/);
		(subject().element() as HTMLElement).focus();
		await userEvent.keyboard('u');
		expect(mocks.put).toHaveBeenCalledWith('/api/v1/mails/{id}/read', {
			params: { path: { id: 997 } },
			body: { read: mails.find((one) => one.id === 997)!.is_read === false }
		});
		mocks.goto.mockReset();
		goBack.mockImplementationOnce(() => {});
		app.arrive('');
		await open('?mail=999');
		await row(0).click();
		app.page.state = { aboveList: 1 };
		(subject().element() as HTMLElement).focus();
		await userEvent.keyboard('{Escape}{Escape}');
		expect(goBack).toHaveBeenCalledTimes(1);
	});

	it.each([
		[
			'the stream connects again',
			() => Promise.resolve(mocks.listeners.forEach((one) => one.onConnect()))
		],
		[
			'the mailbox refuses a mark',
			async () => {
				mocks.put.mockImplementation(() => answer(undefined, 502));
				(subject().element() as HTMLElement).focus();
				await userEvent.keyboard('u');
			}
		]
	])('reads the facts again when %s', async (_, happen) => {
		await open('?mail=999');
		await expect.element(subject()).toHaveTextContent('Photos du week-end');
		const before = asked('/api/v1/mails/{id}');
		await happen();
		await vi.waitFor(() => expect(asked('/api/v1/mails/{id}')).toBeGreaterThan(before));
	});

	it('shows a new mail from its top', async () => {
		mails[1] = { ...mails[1], preview: 'A long line.\n'.repeat(200) };
		mails[2] = { ...mails[2], preview: 'Another long line.\n'.repeat(200) };
		await open();
		await row(1).click();
		// Here nothing bounds the height of the page: the pane is given one.
		pane().style.height = '300px';
		await expect.poll(() => pane().scrollHeight).toBeGreaterThan(pane().clientHeight + 500);
		pane().scrollTo(0, 500);
		expect(pane().scrollTop).toBeGreaterThan(0);
		await row(2).click();
		await vi.waitFor(() => expect(pane().scrollTop).toBe(0));
	});

	it('takes the focus to the subject when the open mail is opened again with Enter', async () => {
		await open();
		await row(1).click();
		await expect.element(subject()).toHaveTextContent('Photos du week-end');
		expect(focused()).toBe(1);
		await userEvent.keyboard('{Enter}');
		await expect.element(subject()).toHaveFocus();
	});

	it('keeps the place in the list of one pane, which does not refresh under the mail', async () => {
		await browser.viewport(800, 700);
		await open();
		window.scrollTo(0, 900);
		const at = window.scrollY;
		rows()[12].click();
		await expect.element(subject()).toHaveFocus();
		const before = mailRequests();
		mails = [{ ...mails[0], id: 2000, subject: 'Arrived meanwhile' }, ...mails];
		say('mails_changed');
		await new Promise((done) => setTimeout(done, CHANGES_MS + 500));
		await userEvent.keyboard('{Escape}');
		await vi.waitFor(() => expect(focused()).toBe(12));
		expect(window.scrollY).toBe(at);
		expect(document.body.textContent).not.toContain('Arrived meanwhile');
		// It heard, and looked, without showing anything under the user.
		expect(mailRequests()).toBeGreaterThan(before);
	});
});

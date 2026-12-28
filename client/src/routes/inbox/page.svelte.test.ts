import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { page as browser, userEvent } from 'vitest/browser';
import { render } from 'vitest-browser-svelte';
import { inventedMails, mailPage, folders, tags } from '../../../e2e/mails';
import type { components } from '../../lib/api/schema';
import { locale } from '../../lib/i18n/locale.svelte';
import { CHANGES_MS } from '../../lib/inbox/list.svelte';
import * as app from '../../lib/reader/fixtures-app.svelte';
import { messages } from '../../lib/ui';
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
	const goBack = vi.fn(() => app.back());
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
		vi.spyOn(history, 'back').mockImplementation(goBack);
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
		const button = document.querySelector('article button') as HTMLButtonElement;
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
		expect(app.page.state).toEqual({ fromList: true });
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
		await expect.element(browser.getByRole('dialog')).toMatchTextContent(/Open the mail/);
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
		say('mails_changed');
		await new Promise((done) => setTimeout(done, CHANGES_MS + 300));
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

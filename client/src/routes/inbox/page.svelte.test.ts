import { beforeEach, describe, expect, it, vi } from 'vitest';
import { page as browser, userEvent } from 'vitest/browser';
import { render } from 'vitest-browser-svelte';
import { inventedMails, mailPage, folders, tags } from '../../../e2e/mails';
import type { components } from '../../lib/api/schema';
import { locale } from '../../lib/i18n/locale.svelte';
import { CHANGES_MS } from '../../lib/inbox/list.svelte';
import { messages } from '../../lib/ui';
import '../../lib/ui/tokens.css';
import Page from './+page.svelte';

type Schemas = components['schemas'];
type Query = Record<string, string | number | boolean | (string | number)[]>;

const mocks = vi.hoisted(() => ({
	page: { url: new URL('http://localhost/inbox') },
	goto: vi.fn(),
	get: vi.fn(),
	put: vi.fn(),
	post: vi.fn(),
	listeners: new Set<{ onConnect(): void; onEvent(event: unknown): void }>()
}));
vi.mock('$app/navigation', () => ({ goto: mocks.goto }));
vi.mock('$app/state', () => ({ page: mocks.page }));
vi.mock('../../lib/api/app', () => ({
	api: { GET: mocks.get, PUT: mocks.put, POST: mocks.post }
}));
vi.mock('../../lib/auth/session.svelte', () => ({ session: { signedIn: true } }));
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

const answer = (data: unknown, status = 200) =>
	Promise.resolve({ data, response: { status, ok: status < 400 } });

beforeEach(async () => {
	mails = inventedMails(Date.now());
	accounts = [account(1, 'ann@example.com'), account(2, 'ann@example.org')];
	failing = false;
	job = markJob;
	mocks.page.url = new URL('http://localhost/inbox');
	mocks.goto.mockReset();
	mocks.put.mockReset().mockImplementation(() => answer(undefined, 204));
	mocks.post.mockReset().mockImplementation(() => answer({ job_id: 20 }, 202));
	mocks.get
		.mockReset()
		.mockImplementation((path: string, options?: { params: { query: Query } }) => {
			if (path === '/api/v1/accounts') return answer({ accounts, connectable: [] });
			if (path === '/api/v1/tags') return answer(tags);
			if (path === '/api/v1/folders') return answer(folders);
			if (path === '/api/v1/jobs/{id}') return answer(job);
			if (failing) return Promise.reject(new TypeError('Failed to fetch'));
			const query = new URLSearchParams();
			for (const [key, value] of Object.entries(options?.params.query ?? {}))
				for (const one of [value].flat()) query.append(key, String(one));
			return answer(mailPage(mails, query));
		});
	messages.hide();
	locale.set('en');
	await browser.viewport(1100, 800);
	window.scrollTo(0, 0);
});

const say = (type: string) => mocks.listeners.forEach((one) => one.onEvent({ type }));
const rows = () => [...document.querySelectorAll('article')];
const focused = () => rows().indexOf(document.activeElement as HTMLElement);
const mailRequests = () => mocks.get.mock.calls.filter(([path]) => path === '/api/v1/mails').length;

async function open(search = '') {
	mocks.page.url = new URL(`http://localhost/inbox${search}`);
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
		mails[0] = { ...mails[0], sent: true, recipients: ['bob@example.net'], tag: null };
		const screen = await open('?spam=shown');
		await expect.element(screen.getByText('To: bob@example.net')).toBeVisible();
		const phishing = screen.getByRole('article').nth(3);
		await expect.element(phishing).toMatchTextContent(/Phishing/);
		await expect.element(phishing).not.toMatchTextContent(/Spam/);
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
		mocks.page.url = new URL('http://localhost/inbox?tag=promotion');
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

describe('read and unread', () => {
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

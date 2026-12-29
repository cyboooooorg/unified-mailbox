import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { page as browser, userEvent } from 'vitest/browser';
import { render } from 'vitest-browser-svelte';
import { folders, inventedMails, mailPage, tags } from '../../../e2e/mails';
import type { components } from '../../lib/api/schema';
import { locale } from '../../lib/i18n/locale.svelte';
import * as app from '../../lib/reader/fixtures-app.svelte';
import { messages } from '../../lib/ui';
import '../../lib/ui/tokens.css';
import Page from './+page.svelte';

type Schemas = components['schemas'];
type Mail = Schemas['MailDto'];
type Query = Record<string, string | number | boolean | (string | number)[]>;
interface Asked {
	body?: { ids: number[]; to: Mail['location'] };
	params?: { path: { job_id: number } };
}

const mocks = vi.hoisted(() => ({ goto: vi.fn(), get: vi.fn(), put: vi.fn(), post: vi.fn() }));
vi.mock('$app/navigation', () => ({ goto: mocks.goto }));
vi.mock('$app/state', () => import('../../lib/reader/fixtures-app.svelte'));
vi.mock('../../lib/api/app', () => ({
	api: { GET: mocks.get, PUT: mocks.put, POST: mocks.post }
}));
vi.mock('../../lib/auth/session.svelte', () => ({ session: { signedIn: true } }));
vi.mock('../../lib/events/hub.svelte', () => ({ events: { subscribe: () => () => {} } }));

let mails: Mail[];
/** What the next jobs count as failed. */
let failed: number;
/** The jobs, still running while `held`. */
let held: boolean;

const answer = (data: unknown, status = 200) =>
	Promise.resolve({ data, response: { status, ok: status < 400 } });
const moves = () =>
	mocks.post.mock.calls
		.filter(([path]) => path === '/api/v1/mails/move')
		.map(([, asked]) => (asked as Asked).body!);
const undos = () =>
	mocks.post.mock.calls
		.filter(([path]) => path === '/api/v1/mails/moves/{job_id}/undo')
		.map(([, asked]) => (asked as Asked).params!.path.job_id);

beforeEach(async () => {
	mails = inventedMails(Date.now());
	failed = 0;
	held = false;
	const before = new Map<number, Mail[]>();
	mocks.goto.mockReset().mockImplementation(app.navigate);
	vi.spyOn(history, 'back').mockImplementation(app.back);
	app.arrive('');
	mocks.put.mockReset().mockImplementation(() => answer(undefined, 204));
	mocks.post.mockReset().mockImplementation((path: string, asked: Asked) => {
		const job_id = 20 + before.size;
		if (asked.body) {
			before.set(job_id, mails);
			const { ids, to } = asked.body;
			if (failed === 0) {
				mails = mails.map((mail) => (ids.includes(mail.id) ? { ...mail, location: to } : mail));
			}
		} else if (path.endsWith('/undo')) mails = before.get(asked.params!.path.job_id)!;
		return answer({ job_id }, 202);
	});
	mocks.get
		.mockReset()
		.mockImplementation(
			(path: string, options?: { params: { query: Query; path?: { id: number } } }) => {
				const id = options?.params.path?.id;
				if (path === '/api/v1/accounts') {
					return answer({ accounts: [{ id: 1, email: 'ann@example.com' }], connectable: [] });
				}
				if (path === '/api/v1/tags') return answer(tags);
				if (path === '/api/v1/folders') return answer(folders);
				if (path === '/api/v1/jobs/{id}') {
					return answer({ id, status: held ? 'running' : 'succeeded', failed, counters: {} });
				}
				if (path === '/api/v1/mails/{id}') {
					const mail = mails.find((one) => one.id === id);
					return answer({ ...mail, text: 'Invented', formatted: false, authenticated: true });
				}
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
	// Away from the rows and the buttons: no tooltip opens by itself.
	await userEvent.unhover(document.body);
});
afterEach(() => vi.restoreAllMocks());

const rows = () => [...document.querySelectorAll('article')];
const ids = () => rows().map((row) => Number(row.dataset.id));
const row = (at: number) => browser.getByRole('article').nth(at);
const said = () => messages.current?.text;
const subject = () => browser.getByRole('heading', { level: 1 }).last();
const reader = () => browser.getByRole('region').last();

async function open(search = '') {
	app.arrive(search);
	const screen = await render(Page);
	await expect.element(row(0)).toBeVisible();
	return screen;
}
const press = (keys: string) => userEvent.keyboard(keys);

describe('from the list', () => {
	it('archives a mail from its row, and puts it back', async () => {
		const screen = await open();
		await expect.element(screen.getByText('52 mails')).toBeVisible();
		await row(1).hover();
		await row(1).getByRole('button', { name: 'Archive' }).click();
		expect(ids()).not.toContain(999);
		expect(moves()).toEqual([{ ids: [999], to: 'archive' }]);
		await expect.element(screen.getByText('51 mails')).toBeVisible();
		expect(said()).toBe('Mail archived.');
		messages.undo();
		await vi.waitFor(() => expect(ids()[1]).toBe(999));
		await vi.waitFor(() => expect(said()).toBe('Action undone.'));
		expect(undos()).toEqual([20]);
	});

	it.each([
		['e', 'archive', 'Mail archived.'],
		['#', 'trash', 'Mail moved to the trash.'],
		['{Delete}', 'trash', 'Mail moved to the trash.'],
		['!', 'junk', 'Mail moved to junk.']
	])('sends the current mail away with %s', async (key, to, text) => {
		await open();
		rows()[0].focus();
		await press(key);
		expect(moves()).toEqual([{ ids: [1000], to }]);
		expect(said()).toBe(text);
		await vi.waitFor(() => expect(document.activeElement).toBe(rows()[0]));
		await press('z');
		await vi.waitFor(() => expect(ids()[0]).toBe(1000));
	});

	it('does nothing where the action does not apply, nor again while a key is held', async () => {
		mails[0] = { ...mails[0], gone: true };
		mails[1] = { ...mails[1], sent: true };
		const screen = await open();
		rows()[0].focus();
		await press('ei#');
		rows()[1].focus();
		await press('e');
		await expect
			.element(row(0).getByRole('button', { name: 'Archive' }))
			.toHaveAttribute('aria-disabled', 'true');
		rows()[2].focus();
		await press('i');
		await press('{Control>}e{/Control}');
		rows()[2].dispatchEvent(
			new KeyboardEvent('keydown', { key: 'e', repeat: true, bubbles: true, cancelable: true })
		);
		expect(moves()).toEqual([]);
		await expect.element(screen.getByText('52 mails')).toBeVisible();
	});

	it('moves back to the inbox with i, and keeps a row the filters still show', async () => {
		mails[0] = { ...mails[0], location: 'archive' };
		await open('?in=everywhere');
		rows()[0].focus();
		await press('i');
		expect(moves()).toEqual([{ ids: [1000], to: 'inbox' }]);
		await expect.element(row(0)).toMatchTextContent(/Moved: Inbox/);
		messages.undo();
		await expect.element(row(0)).not.toMatchTextContent(/Moved/);
	});

	it('undoes with z once the last mail has left', async () => {
		mails = mails.slice(0, 1);
		const screen = await open();
		rows()[0].focus();
		await press('e');
		await expect.element(screen.getByText('Nothing in your inbox.')).toBeVisible();
		(document.activeElement as HTMLElement).blur();
		await press('z');
		await expect.element(row(0)).toBeVisible();
	});

	it('brings back a mail the mailbox refused', async () => {
		failed = 1;
		await open();
		rows()[0].focus();
		await press('e');
		await vi.waitFor(() => expect(said()).toBe('1 mail could not be moved.'));
		expect(messages.current?.undo).toBeUndefined();
		expect(ids()[0]).toBe(1000);
	});
});

describe('a selection', () => {
	async function select(screen: Awaited<ReturnType<typeof open>>, ...at: number[]) {
		await screen.getByRole('button', { name: 'Select' }).click();
		for (const one of at) await row(one).click();
	}

	it.each([
		['Archive', 'archive', '2 mails archived.'],
		['Move to trash', 'trash', '2 mails moved to the trash.']
	])('goes with %s', async (name, to, text) => {
		const screen = await open();
		await select(screen, 0, 2);
		await screen.getByRole('toolbar').getByRole('button', { name }).click();
		expect(moves()).toEqual([{ ids: [1000, 998], to }]);
		expect(said()).toBe(text);
		await expect.element(screen.getByRole('toolbar')).not.toBeInTheDocument();
		expect(ids().slice(0, 2)).toEqual([999, 996]);
	});

	it('goes to the junk from the menu, and is disabled while nothing is selected', async () => {
		const screen = await open();
		await select(screen);
		for (const name of ['Archive', 'Move to trash']) {
			const button = screen.getByRole('toolbar').getByRole('button', { name });
			await expect.element(button).toHaveAttribute('aria-disabled', 'true');
		}
		await row(0).click();
		await screen.getByRole('button', { name: 'More actions' }).click();
		const inbox = screen.getByRole('menuitem', { name: 'Move to inbox' });
		await expect.element(inbox).toHaveAttribute('aria-disabled', 'true');
		await screen.getByRole('menuitem', { name: 'Spam' }).click();
		await vi.waitFor(() => expect(moves()).toEqual([{ ids: [1000], to: 'junk' }]));
	});

	it('takes only the mails the action applies to', async () => {
		mails[1] = { ...mails[1], location: 'trash' };
		const screen = await open('?in=inbox&in=trash');
		await select(screen, 0, 1);
		await press('e');
		expect(moves()).toEqual([{ ids: [1000], to: 'archive' }]);
	});

	it('says which part failed, and still undoes the rest', async () => {
		const screen = await open();
		await select(screen, 0, 1, 2);
		failed = 1;
		await press('e');
		await vi.waitFor(() => expect(said()).toBe('2 mails archived. 1 mail could not be moved.'));
		failed = 0;
		messages.undo();
		await vi.waitFor(() => expect(undos()).toEqual([20]));
	});
});

describe('from the open mail', () => {
	async function reading(at: number, search = '') {
		const screen = await open(search);
		await row(at).click();
		await vi.waitFor(() => expect(app.page.url.search).toContain('mail='));
		await expect.element(reader().getByRole('button', { name: 'Archive' })).toBeVisible();
		return screen;
	}
	const openMail = () => new URLSearchParams(app.page.url.search).get('mail');

	it('opens the next one, with the focus on its subject, in the same entry', async () => {
		await reading(1);
		await reader().getByRole('button', { name: 'Archive' }).click();
		expect(moves()).toEqual([{ ids: [999], to: 'archive' }]);
		await vi.waitFor(() => expect(openMail()).toBe('998'));
		await expect.element(subject()).toMatchTextContent('Votre commande');
		await expect.element(subject()).toHaveFocus();
		expect(app.entries).toHaveLength(2);
	});

	it('opens the previous one at the end of the list, then none', async () => {
		mails = mails.slice(0, 2);
		const screen = await reading(1);
		await reader().getByRole('button', { name: 'Move to trash' }).click();
		await vi.waitFor(() => expect(openMail()).toBe('1000'));
		await expect.element(subject()).toMatchTextContent('Visite de mardi');
		await press('e');
		await vi.waitFor(() => expect(openMail()).toBeNull());
		await expect.element(screen.getByText('Choose a mail to read it.')).toBeVisible();
	});

	it('comes back to the list in one pane', async () => {
		await browser.viewport(390, 800);
		await reading(1);
		await reader().getByRole('button', { name: 'Archive' }).click();
		await vi.waitFor(() => expect(openMail()).toBeNull());
		expect(ids()).not.toContain(999);
	});

	it('stays open where the filters still show it, and says its new place', async () => {
		await reading(1, '?in=everywhere');
		held = true;
		await reader().getByRole('button', { name: 'Archive' }).click();
		await expect
			.element(reader().getByRole('button', { name: 'Archive' }))
			.toHaveAttribute('aria-disabled', 'true');
		expect(openMail()).toBe('999');
		await expect.element(row(1)).toMatchTextContent(/Moved: Archive/);
		messages.undo();
		await expect
			.element(reader().getByRole('button', { name: 'Archive' }))
			.toHaveAttribute('aria-disabled', 'false');
		held = false;
	});

	it('says that a mail of the junk is not spam', async () => {
		const screen = await reading(0, '?in=junk&spam=shown');
		await reader().getByRole('button', { name: 'More actions' }).click();
		const spam = screen.getByRole('menuitem', { name: 'Spam', exact: true });
		await expect.element(spam).toHaveAttribute('aria-disabled', 'true');
		await screen.getByRole('menuitem', { name: 'Not spam' }).click();
		await vi.waitFor(() => expect(moves()).toEqual([{ ids: [500], to: 'inbox' }]));
	});

	it('moves with the keys a mail the list does not show', async () => {
		await open('?mail=500');
		await expect.element(subject()).toMatchTextContent('Vous avez gagné');
		(document.activeElement as HTMLElement).blur();
		await press('i');
		expect(moves()).toEqual([{ ids: [500], to: 'inbox' }]);
		expect(openMail()).toBe('500');
	});

	it('moves the selection rather than the open mail', async () => {
		const screen = await reading(0);
		await screen.getByRole('button', { name: 'Select' }).click();
		await row(2).click();
		(subject().element() as HTMLElement).focus();
		await press('e');
		expect(moves()).toEqual([{ ids: [998], to: 'archive' }]);
		expect(openMail()).toBe('1000');
	});

	it('acts on the open mail with its buttons, whatever is selected', async () => {
		const screen = await reading(0);
		await screen.getByRole('button', { name: 'Select' }).click();
		await row(2).click();
		await reader().getByRole('button', { name: 'Archive' }).click();
		expect(moves()).toEqual([{ ids: [1000], to: 'archive' }]);
		await expect.element(screen.getByRole('toolbar')).toBeVisible();
	});

	it('keeps the focus on a button that its own press disables', async () => {
		await reading(1, '?in=everywhere');
		const button = reader().getByRole('button', { name: 'Archive' });
		(button.element() as HTMLElement).focus();
		await press('{Enter}');
		await expect.element(button).toHaveAttribute('aria-disabled', 'true');
		await expect.element(button).toHaveFocus();
		await press('{Enter}');
		expect(moves()).toHaveLength(1);
	});
});

it('keeps the Undo of the last action when an earlier one ends', async () => {
	await open();
	rows()[0].focus();
	await press('e');
	await vi.waitFor(() => expect(document.activeElement).toBe(rows()[0]));
	held = true;
	await press('z');
	rows()[2].focus();
	await press('#');
	held = false;
	await vi.waitFor(() => expect(undos()).toEqual([20]));
	await new Promise((done) => setTimeout(done, 1500));
	expect(said()).toBe('Mail moved to the trash.');
	expect(messages.current?.undo).toBeDefined();
});

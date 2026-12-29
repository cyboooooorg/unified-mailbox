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
	body?: { ids: number[]; to: Mail['location']; locked?: boolean };
	params?: { path: { job_id: number } };
}

interface LockAsked {
	body: { ids?: number[]; locked: boolean };
	params?: { path: { id: number } };
}

const mocks = vi.hoisted(() => ({ goto: vi.fn(), get: vi.fn(), put: vi.fn(), post: vi.fn() }));
vi.mock('$app/navigation', () => ({ goto: mocks.goto }));
vi.mock('$app/state', () => import('../../lib/reader/fixtures-app.svelte'));
vi.mock('../../lib/api/app', () => ({
	api: { GET: mocks.get, PUT: mocks.put, POST: mocks.post }
}));
vi.mock('../../lib/auth/session.svelte', () => ({ session: { signedIn: true } }));
const listeners = vi.hoisted(() => new Set<{ onConnect(): void }>());
vi.mock('../../lib/events/hub.svelte', () => ({
	events: {
		subscribe(listener: { onConnect(): void }) {
			listeners.add(listener);
			return () => listeners.delete(listener);
		}
	}
}));

let mails: Mail[];
/** What the mailbox answers to a lock; `null`: the server refuses. */
let mailbox: 'written' | 'waiting' | 'unsupported' | null;
/** What the next jobs count as failed. */
let failed: number;
/** How the next jobs end. */
let ended: Schemas['JobStatusDto'];
/** The jobs still run while `held`, but those `released`. */
let held: boolean;
const released = new Set<number>();
/** Ends these jobs, or all of them; what follows them looks again. */
function release(...jobs: number[]) {
	for (const id of jobs) released.add(id);
	if (jobs.length === 0) held = false;
	for (const listener of [...listeners]) listener.onConnect();
}
/** The mails whose document is no longer in the mailbox. */
let missing: number[];

const answer = (data: unknown, status = 200) =>
	Promise.resolve({ data, response: { status, ok: status < 400 } });
const moves = () =>
	mocks.post.mock.calls
		.filter(([path]) => path === '/api/v1/mails/move')
		.map(([, asked]) => (asked as Asked).body!);
/** Each request about a lock: the mails, and whether it locks them. */
const locks = () =>
	[...mocks.put.mock.calls, ...mocks.post.mock.calls]
		.filter(([path]) => String(path).endsWith('/lock'))
		.map(([, asked]) => {
			const { body, params } = asked as LockAsked;
			return [body.ids ?? [params?.path.id], body.locked];
		});
const undos = () =>
	mocks.post.mock.calls
		.filter(([path]) => path === '/api/v1/mails/moves/{job_id}/undo')
		.map(([, asked]) => (asked as Asked).params!.path.job_id);

beforeEach(async () => {
	mails = inventedMails(Date.now());
	mailbox = 'written';
	ended = 'succeeded';
	failed = 0;
	held = false;
	released.clear();
	missing = [];
	let jobs = 20;
	const before = new Map<number, Mail[]>();
	mocks.goto.mockReset().mockImplementation(app.navigate);
	vi.spyOn(history, 'back').mockImplementation(app.back);
	app.arrive('');
	const lock = (ids: number[], locked: boolean) =>
		(mails = mails.map((mail) => (ids.includes(mail.id) ? { ...mail, locked } : mail)));
	mocks.put.mockReset().mockImplementation((path: string, asked: LockAsked) => {
		if (!path.endsWith('/lock')) return answer(undefined, 204);
		if (mailbox === null) return answer(undefined, 409);
		lock([asked.params!.path.id], asked.body.locked);
		return answer({ mailbox });
	});
	mocks.post.mockReset().mockImplementation((path: string, asked: Asked) => {
		if (path === '/api/v1/mails/{id}/view')
			return answer(undefined, missing.length > 0 ? 404 : 500);
		const job_id = jobs++;
		if (path === '/api/v1/mails/lock') {
			if (mailbox === null) return answer(undefined, 503);
			lock(asked.body!.ids, asked.body!.locked!);
		} else if (asked.body) {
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
					return answer({
						id,
						status: held && !released.has(id!) ? 'running' : ended,
						failed,
						counters: mailbox === null ? {} : { [mailbox]: 1 }
					});
				}
				if (path === '/api/v1/mails/{id}') {
					const mail = mails.find((one) => one.id === id);
					return answer({
						...mail,
						text: 'Invented',
						formatted: missing.includes(id!),
						authenticated: true
					});
				}
				const query = new URLSearchParams();
				for (const [key, value] of Object.entries(options?.params.query ?? {}))
					for (const one of [value].flat()) query.append(key, String(one));
				return answer(mailPage(mails, query));
			}
		);
	while (messages.current) messages.hide();
	localStorage.removeItem('unified-mailbox.list-width');
	locale.set('en');
	await browser.viewport(1100, 800);
	window.scrollTo(0, 0);
	// Away from the rows and the buttons: no tooltip opens by itself.
	await userEvent.unhover(document.body);
});
afterEach(() => {
	// No job of this test ends in the next one.
	release();
	vi.restoreAllMocks();
});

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
		await vi.waitFor(() => expect(said()).toBe('Action undone.'));
		expect(undos()).toEqual([20]);
		expect(ids().slice(0, 3)).toEqual([1000, 999, 998]);
	});

	it('stays when the key applies to none of its mails', async () => {
		mails[0] = { ...mails[0], gone: true };
		const screen = await open();
		await select(screen, 0);
		await press('e');
		expect(moves()).toEqual([]);
		await expect.element(screen.getByRole('toolbar')).toBeVisible();
	});

	it('speaks of spam in its menu only when every mail is in the junk', async () => {
		mails[0] = { ...mails[0], location: 'junk' };
		const screen = await open('?in=inbox&in=junk&spam=shown');
		const more = screen.getByRole('button', { name: 'More actions' });
		const inbox = screen.getByRole('menuitem', { name: 'Move to inbox' });
		await select(screen);
		await more.click();
		await expect.element(inbox).toHaveAttribute('aria-disabled', 'true');
		await press('{Escape}');
		await expect.element(inbox).not.toBeInTheDocument();
		await row(0).click();
		await row(1).click();
		await more.click();
		await expect.element(inbox).toBeVisible();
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

	it('takes a held key once', async () => {
		await reading(0);
		(subject().element() as HTMLElement).focus();
		subject()
			.element()
			.dispatchEvent(
				new KeyboardEvent('keydown', { key: 'e', repeat: true, bubbles: true, cancelable: true })
			);
		expect(moves()).toEqual([]);
	});

	it('moves nothing once the mailbox no longer has the mail', async () => {
		missing = [1000];
		await open('?mail=1000');
		const button = reader().getByRole('button', { name: 'Archive' });
		await expect.element(button).toHaveAttribute('aria-disabled', 'true');
		(subject().element() as HTMLElement).focus();
		await press('e');
		expect(moves()).toEqual([]);
	});

	it('knows the new place of a mail opened while it moves', async () => {
		await open('?in=everywhere');
		held = true;
		// The server still says "inbox".
		const before = mails;
		rows()[1].focus();
		await press('e');
		mails = before;
		await row(1).click();
		const button = reader().getByRole('button', { name: 'Archive' });
		await expect.element(button).toHaveAttribute('aria-disabled', 'true');
	});

	it('leaves the focus in the list when the key came from there', async () => {
		await reading(1);
		rows()[1].focus();
		await press('e');
		await expect.element(subject()).toMatchTextContent('Votre commande');
		await vi.waitFor(() => expect(document.activeElement).toBe(rows()[1]));
	});

	it('reads the facts again when a move or its undo failed', async () => {
		await reading(0, '?in=everywhere');
		const reads = () =>
			mocks.get.mock.calls.filter(([path]) => path === '/api/v1/mails/{id}').length;
		failed = 1;
		let before = reads();
		await reader().getByRole('button', { name: 'Archive' }).click();
		await vi.waitFor(() => expect(said()).toBe('1 mail could not be moved.'));
		await vi.waitFor(() => expect(reads()).toBe(before + 1));
		failed = 0;
		await reader().getByRole('button', { name: 'Archive' }).click();
		await vi.waitFor(() => expect(said()).toBe('Mail archived.'));
		failed = 1;
		before = reads();
		messages.undo();
		await vi.waitFor(() => expect(said()).toBe('1 mail could not be put back.'));
		await vi.waitFor(() => expect(reads()).toBe(before + 1));
	});
});

describe('several actions', () => {
	const trashed = 'Mail moved to the trash.';
	/** Moves the third mail to the trash, once the first was archived. */
	async function trashAnother() {
		rows()[2].focus();
		await press('#');
		expect(said()).toBe(trashed);
	}

	it('keep the Undo of the last one when an earlier undo fails', async () => {
		await open();
		rows()[0].focus();
		await press('e');
		await vi.waitFor(() => expect(document.activeElement).toBe(rows()[0]));
		held = true;
		await press('z');
		await vi.waitFor(() => expect(undos()).toEqual([20]));
		await trashAnother();
		failed = 1;
		const following = listeners.size;
		release(21);
		await vi.waitFor(() => expect(listeners.size).toBe(following - 1));
		await new Promise((done) => setTimeout(done));
		expect(said()).toBe(trashed);
		expect(messages.current?.undo).toBeDefined();
		messages.hide();
		expect(said()).toBe('1 mail could not be put back.');
	});

	it('keep the Undo of the last one when an earlier reading fails', async () => {
		let refuse!: () => void;
		mocks.put.mockReturnValueOnce(
			new Promise((_, reject) => (refuse = () => reject(new TypeError())))
		);
		await open();
		rows()[0].focus();
		await press('u');
		await trashAnother();
		refuse();
		await new Promise((done) => setTimeout(done, 50));
		expect(said()).toBe(trashed);
		messages.hide();
		expect(said()).toMatch(/did not take the change/);
	});
});

describe('locking', () => {
	const LOCKED = 'Mail locked. Automatic sorting will not move it.';
	const UNLOCKED = 'Mail unlocked. Automatic sorting can move it.';
	const padlock = (at: number) => row(at).getByText('Locked', { exact: true });
	const fact = () => reader().getByText('No automatic action moves this mail.');
	async function select(screen: Awaited<ReturnType<typeof open>>, ...at: number[]) {
		await screen.getByRole('button', { name: 'Select' }).click();
		for (const one of at) await row(one).click();
	}
	const more = (within: { getByRole: typeof browser.getByRole } = browser) =>
		within.getByRole('button', { name: 'More actions' }).click();
	const item = (name: string) => browser.getByRole('menuitem', { name, exact: true });

	it('locks a mail from its row, and undoes it', async () => {
		await open();
		await row(1).hover();
		await row(1).getByRole('button', { name: 'Lock', exact: true }).click();
		await expect.element(padlock(1)).toBeInTheDocument();
		expect(said()).toBe(LOCKED);
		await expect.element(row(1).getByRole('button', { name: 'Unlock' })).toBeInTheDocument();
		await userEvent.unhover(document.body);
		messages.undo();
		await expect.element(padlock(1)).not.toBeInTheDocument();
		await vi.waitFor(() => expect(said()).toBe('Action undone.'));
		expect(locks()).toEqual([
			[[999], true],
			[[999], false]
		]);
	});

	it('unlocks the current mail with v, once while the key is held', async () => {
		await open();
		rows()[0].focus();
		await press('v');
		expect(said()).toBe(UNLOCKED);
		rows()[0].dispatchEvent(
			new KeyboardEvent('keydown', { key: 'v', repeat: true, bubbles: true, cancelable: true })
		);
		await press('{Control>}v{/Control}');
		expect(locks()).toEqual([[[1000], false]]);
		await press('z');
		await expect.element(padlock(0)).toBeInTheDocument();
	});

	it('locks those of a selection that are not, and Undo leaves the others', async () => {
		const screen = await open();
		await select(screen, 0, 1, 2);
		await more();
		await item('Lock').click();
		await vi.waitFor(() =>
			expect(said()).toBe('2 mails locked. Automatic sorting will not move them.')
		);
		await expect.element(screen.getByRole('toolbar')).not.toBeInTheDocument();
		messages.undo();
		await vi.waitFor(() => expect(said()).toBe('Action undone.'));
		expect(locks()).toEqual([
			[[999, 998], true],
			[[999, 998], false]
		]);
		await expect.element(padlock(0)).toBeInTheDocument();
	});

	it('unlocks a selection whose mails are all locked, with the key', async () => {
		mails[1] = { ...mails[1], locked: true };
		const screen = await open();
		await select(screen, 0, 1);
		await more();
		await expect.element(item('Unlock')).toBeVisible();
		await press('{Escape}');
		await expect.element(item('Unlock')).not.toBeInTheDocument();
		// The keys are those of the list.
		rows()[0].focus();
		await press('v');
		expect(locks()).toEqual([[[1000, 999], false]]);
	});

	it('does nothing for a mail that is missing', async () => {
		mails[1] = { ...mails[1], gone: true };
		const screen = await open();
		rows()[1].focus();
		await press('v');
		const button = row(1).getByRole('button', { name: 'Lock', exact: true });
		await expect.element(button).toHaveAttribute('aria-disabled', 'true');
		await select(screen, 1);
		await press('v');
		await expect.element(screen.getByRole('toolbar')).toBeVisible();
		await more();
		await expect.element(item('Lock')).toHaveAttribute('aria-disabled', 'true');
		expect(locks()).toEqual([]);
	});

	it.each([
		['waiting', 'Not in your mailbox yet: the server will try again.'],
		['unsupported', 'Your mailbox cannot store it: it stays in the app.']
	] as const)('says that the mailbox does not have it: %s', async (state, text) => {
		mailbox = state;
		const screen = await open();
		rows()[1].focus();
		await press('v');
		await vi.waitFor(() => expect(said()).toBe(text));
		await expect.element(padlock(1)).toBeInTheDocument();
		await press('z');
		await expect.element(padlock(1)).not.toBeInTheDocument();
		await vi.waitFor(() => expect(messages.current?.undo).toBeUndefined());
		expect(said()).toBe(
			state === 'waiting' ? text : 'Your mailbox cannot remove its lock: only the app is unlocked.'
		);
		await select(screen, 1, 2);
		await press('v');
		await vi.waitFor(() => expect(said()).toBe(text));
		expect(messages.current?.undo).toBeDefined();
	});

	it('puts the padlock back when the server refuses', async () => {
		mailbox = null;
		const screen = await open();
		rows()[1].focus();
		await press('v');
		await vi.waitFor(() =>
			expect(said()).toBe('The lock could not be changed: the mail is as it was.')
		);
		expect(messages.current?.undo).toBeUndefined();
		await expect.element(padlock(1)).not.toBeInTheDocument();
		await select(screen, 1, 2);
		await press('v');
		await vi.waitFor(() => expect(said()).toBe('2 mails could not be locked or unlocked.'));
	});

	it.each(['failed', 'interrupted'] as const)('waits for the next sync: %s', async (status) => {
		ended = status;
		const screen = await open();
		await select(screen, 1, 2);
		await press('v');
		await vi.waitFor(() =>
			expect(said()).toBe('Not in your mailbox yet: the server will try again.')
		);
		await expect.element(padlock(1)).toBeInTheDocument();
	});

	it('says which part of a selection failed, and still undoes the rest', async () => {
		failed = 1;
		const screen = await open();
		await select(screen, 1, 2);
		await press('v');
		await vi.waitFor(() =>
			expect(said()).toBe('The lock could not be changed: the mail is as it was.')
		);
		expect(messages.current?.undo).toBeDefined();
	});

	it('puts the open mail back too when the server refuses', async () => {
		await open('?mail=1000');
		await expect.element(fact()).toBeVisible();
		mailbox = null;
		(subject().element() as HTMLElement).focus();
		await press('v');
		await vi.waitFor(() =>
			expect(said()).toBe('The lock could not be changed: the mail is as it was.')
		);
		await expect.element(fact()).toBeVisible();
	});

	it('says nothing more of a lock undone before the mailbox answered', async () => {
		held = true;
		mailbox = 'waiting';
		const screen = await open();
		await select(screen, 1, 2);
		await press('v');
		messages.undo();
		mailbox = 'written';
		release();
		await vi.waitFor(() => expect(said()).toBe('Action undone.'));
		await expect.element(padlock(1)).not.toBeInTheDocument();
	});

	it('acts on the open mail from its menu, whatever is selected', async () => {
		const screen = await open('?mail=1000');
		await expect.element(fact()).toBeVisible();
		await select(screen, 2);
		await more(reader());
		await item('Unlock').click();
		await expect.element(fact()).not.toBeInTheDocument();
		await expect.element(padlock(0)).not.toBeInTheDocument();
		expect(locks()).toEqual([[[1000], false]]);
		await expect.element(screen.getByRole('toolbar')).toBeVisible();
		// The key moves the selection first.
		(subject().element() as HTMLElement).focus();
		await press('v');
		expect(locks()).toContainEqual([[998], true]);
		await expect.element(padlock(2)).toBeInTheDocument();
		await expect.element(fact()).not.toBeInTheDocument();
	});

	it('locks with v an open mail the list does not show', async () => {
		mails[1] = { ...mails[1], location: 'archive' };
		await open('?mail=999');
		await expect.element(subject()).toBeVisible();
		await expect.element(reader().getByRole('button', { name: 'Archive' })).toBeVisible();
		(subject().element() as HTMLElement).focus();
		subject()
			.element()
			.dispatchEvent(
				new KeyboardEvent('keydown', { key: 'v', repeat: true, bubbles: true, cancelable: true })
			);
		await press('v');
		await expect.element(fact()).toBeVisible();
		expect(locks()).toEqual([[[999], true]]);
		await press('v');
		await expect.element(fact()).not.toBeInTheDocument();
	});

	it('locks nothing once the mailbox no longer has the open mail', async () => {
		missing = [999];
		await open('?mail=999');
		await expect
			.element(reader().getByRole('button', { name: 'Archive' }))
			.toHaveAttribute('aria-disabled', 'true');
		(subject().element() as HTMLElement).focus();
		await press('v');
		await more(reader());
		await expect.element(item('Lock')).toHaveAttribute('aria-disabled', 'true');
		expect(locks()).toEqual([]);
	});

	it('takes an unlocked mail out of the locked ones, once closed when it is open', async () => {
		mails = mails.slice(0, 2).map((mail) => ({ ...mail, locked: true }));
		await open('?is=locked&mail=1000');
		await vi.waitFor(() => expect(ids()).toEqual([1000, 999]));
		rows()[1].focus();
		await press('v');
		await vi.waitFor(() => expect(ids()).toEqual([1000]));
		await press('v');
		await vi.waitFor(() => expect(locks()).toHaveLength(2));
		await expect.element(padlock(0)).not.toBeInTheDocument();
		expect(ids()).toEqual([1000]);
		await press('{Escape}');
		await vi.waitFor(() => expect(ids()).toEqual([]));
	});
});

it('brings the mail back when the server refuses to start', async () => {
	await open();
	mocks.post.mockImplementationOnce(() => answer(undefined, 500));
	rows()[0].focus();
	await press('e');
	await vi.waitFor(() => expect(said()).toBe('1 mail could not be moved.'));
	expect(ids()[0]).toBe(1000);
	expect(mocks.get).not.toHaveBeenCalledWith('/api/v1/jobs/{id}', expect.anything());
});

it('says that it loads when the mails that left make room for the next page', async () => {
	mails = mails.map((mail) => ({ ...mail, gone: false }));
	const screen = await open();
	const get = mocks.get.getMockImplementation()!;
	let go!: () => void;
	const wait = new Promise<void>((done) => (go = done));
	mocks.get.mockImplementation(async (path: string, options?: { params: { query: Query } }) => {
		if (path === '/api/v1/mails' && options?.params.query.before) await wait;
		return get(path, options) as unknown;
	});
	await screen.getByRole('button', { name: 'Select' }).click();
	await screen.getByRole('toolbar').getByRole('checkbox').click();
	await screen.getByRole('toolbar').getByRole('button', { name: 'Archive' }).click();
	await expect.element(screen.getByText(/^Loading/)).toBeVisible();
	await expect.element(screen.getByText('Nothing in your inbox.')).not.toBeInTheDocument();
	go();
	await expect.element(row(0)).toBeVisible();
});

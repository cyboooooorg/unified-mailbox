import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { page as browser, userEvent } from 'vitest/browser';
import { render } from 'vitest-browser-svelte';
import {
	conversationOf,
	conversationPage,
	folders,
	inventedMails,
	mailPage,
	tags
} from '../../../e2e/mails';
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

interface MuteAsked {
	body: Schemas['MuteMailRequest'];
	params: { path: { id: number } };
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

/** What the server says of accepting a sender. */
let trusting: Schemas['TrustSenderDto'];
/** What the server waits for before it accepts a sender, and why it refuses. */
let accepting: Promise<unknown> | null;
let refusal: string | null;
/** The server starts no undo. */
let stuck: boolean;
let mails: Mail[];
/** What the mailbox answers to a lock; `null`: the server refuses. */
let mailbox: 'written' | 'waiting' | 'unsupported' | null;
/** The mails of one conversation; the others have none the server knows. */
let conversation: number[];
/** The server refuses to mute, or to unmute. */
let deaf: boolean | null;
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
/** Each request about a mute: the mail, and whether it mutes its conversation. */
const mutes = () =>
	mocks.put.mock.calls
		.filter(([path]) => String(path).endsWith('/mute'))
		.map(([, asked]) => [(asked as MuteAsked).params.path.id, (asked as MuteAsked).body.muted]);
const undos = () =>
	mocks.post.mock.calls
		.filter(([path]) => path === '/api/v1/mails/moves/{job_id}/undo')
		.map(([, asked]) => (asked as Asked).params!.path.job_id);

beforeEach(async () => {
	mails = inventedMails(Date.now());
	trusting = {
		pattern: 'example.com',
		kind: 'domain',
		trusted: false,
		rescues_mail: true,
		others: 1
	};
	stuck = false;
	accepting = null;
	refusal = null;
	mailbox = 'written';
	conversation = [1000, 999, 998];
	deaf = null;
	ended = 'succeeded';
	failed = 0;
	held = false;
	released.clear();
	missing = [];
	let jobs = 20;
	const before = new Map<number, Mail[]>();
	mocks.goto.mockReset().mockImplementation(app.navigate);
	vi.spyOn(history, 'go').mockImplementation((by) => app.go(by!));
	app.arrive('');
	const lock = (ids: number[], locked: boolean) =>
		(mails = mails.map((mail) => (ids.includes(mail.id) ? { ...mail, locked } : mail)));
	const mute = ({ body: { muted }, params }: MuteAsked) => {
		if (muted === deaf) return answer(undefined, 500);
		if (!conversation.includes(params.path.id)) {
			const error = { code: 'no_conversation', message: 'invented' };
			return Promise.resolve({ error: { error }, response: { status: 409, ok: false } });
		}
		const archiving = mails
			.filter((mail) => conversation.includes(mail.id) && mail.location === 'inbox')
			.filter((mail) => muted && !mail.locked && !mail.gone)
			.map(({ id }) => id);
		const job_id = archiving.length > 0 ? jobs++ : null;
		mails = mails.map((mail) => (conversation.includes(mail.id) ? { ...mail, muted } : mail));
		if (job_id !== null) {
			before.set(job_id, mails);
			if (failed === 0) {
				mails = mails.map((mail) =>
					archiving.includes(mail.id) ? { ...mail, location: 'archive' } : mail
				);
			}
		}
		return answer({ job_id, archiving });
	};
	mocks.put.mockReset().mockImplementation((path: string, asked: LockAsked) => {
		if (path.endsWith('/mute')) return mute(asked as unknown as MuteAsked);
		if (!path.endsWith('/lock')) return answer(undefined, 204);
		if (mailbox === null) return answer(undefined, 409);
		lock([asked.params!.path.id], asked.body.locked);
		return answer({ mailbox });
	});
	mocks.post.mockReset().mockImplementation((path: string, asked: Asked) => {
		if (path === '/api/v1/mails/{id}/view')
			return answer(undefined, missing.length > 0 ? 404 : 500);
		if (stuck && path.endsWith('/undo')) return answer(undefined, 500);
		const job_id = jobs++;
		if (path.endsWith('/trust-sender')) {
			before.set(job_id, mails);
			const { id } = (asked as unknown as MuteAsked).params.path;
			if (refusal !== null) {
				const error = { code: refusal, message: 'invented' };
				return Promise.resolve({ error: { error }, response: { status: 409, ok: false } });
			}
			if (trusting.rescues_mail && failed === 0) {
				mails = mails.map((mail) => (mail.id === id ? { ...mail, location: 'inbox' } : mail));
			}
			if (accepting) return accepting.then(() => answer({ job_id }, 202));
		} else if (path === '/api/v1/mails/lock') {
			if (mailbox === null) return answer(undefined, 503);
			lock(asked.body!.ids, asked.body!.locked!);
		} else if (asked.body) {
			before.set(job_id, mails);
			const { ids, to } = asked.body;
			if (failed === 0) {
				mails = mails.map((mail) => (ids.includes(mail.id) ? { ...mail, location: to } : mail));
			}
		} else if (path.endsWith('/undo')) {
			// The places only: what was switched since stays.
			const places = new Map(
				before.get(asked.params!.path.job_id)!.map((mail) => [mail.id, mail.location])
			);
			mails = mails.map((mail) => ({ ...mail, location: places.get(mail.id) ?? mail.location }));
		}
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
				if (path === '/api/v1/mails/{id}/trust-sender') return answer(trusting);
				if (path === '/api/v1/mails/{id}/conversation') return answer(conversationOf(mails, id!));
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
				if (path === '/api/v1/conversations')
					return answer(conversationPage(mails, query, conversation));
				return answer(mailPage(mails, query));
			}
		);
	while (messages.current) messages.hide();
	localStorage.removeItem('unified-mailbox.list-width');
	localStorage.removeItem('unified-mailbox.grouped');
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
		// Strong, but not a danger: the main text colour.
		await expect
			.element(row(0).getByText('Moved: Inbox'))
			.toHaveStyle({ color: 'rgb(23, 23, 26)' });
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

describe('muting', () => {
	const MUTED = 'Conversation muted. 2 mails archived.';
	const UNMUTED = 'Conversation unmuted. Its next mails will be sorted as usual.';
	const bell = (at: number) => row(at).getByText('Muted', { exact: true });
	const fact = () => reader().getByText(/^Muted: its next mails go straight to the archive/);
	const more = (within: { getByRole: typeof browser.getByRole } = browser) =>
		within.getByRole('button', { name: 'More actions' }).click();
	const item = (name: string) => browser.getByRole('menuitem', { name, exact: true });
	const focusSubject = () => (subject().element() as HTMLElement).focus();

	// The first mail is locked: it stays.
	it('archives the conversation with m, and undoes it: first the mute, then the mails', async () => {
		const screen = await open();
		rows()[1].focus();
		await press('m');
		await vi.waitFor(() => expect(said()).toBe(MUTED));
		expect(mutes()).toEqual([[999, true]]);
		expect(ids().slice(0, 2)).toEqual([1000, 996]);
		await expect.element(screen.getByText('50 mails')).toBeVisible();
		expect(moves()).toEqual([]);
		await press('z');
		await vi.waitFor(() => expect(said()).toBe('Action undone.'));
		expect(ids().slice(0, 3)).toEqual([1000, 999, 998]);
		expect(mutes()).toEqual([
			[999, true],
			[999, false]
		]);
		expect(undos()).toEqual([20]);
		await expect.element(bell(1)).not.toBeInTheDocument();
	});

	it('shows the bell at once, before the server has answered', async () => {
		await open();
		mocks.put.mockReturnValueOnce(new Promise(() => {}));
		rows()[1].focus();
		await press('m');
		await expect.element(bell(1)).toBeInTheDocument();
		expect(said()).toBeUndefined();
		// Nor does a second press cross the first one.
		await press('m');
		expect(mutes()).toEqual([[999, true]]);
	});

	it('mutes the open mail from its menu, and opens the next one', async () => {
		await open('?mail=999');
		await expect.element(subject()).toMatchTextContent('Photos du week-end');
		await more(reader());
		await item('Mute the conversation').click();
		await vi.waitFor(() => expect(said()).toBe(MUTED));
		await vi.waitFor(() => expect(app.page.url.search).toContain('mail=996'));
	});

	it('changes the open mail where it stays, and says what comes next', async () => {
		await open('?mail=1000');
		conversation = [1000];
		await expect.element(fact()).not.toBeInTheDocument();
		await more(reader());
		await item('Mute the conversation').click();
		await expect.element(fact()).toBeVisible();
		await vi.waitFor(() =>
			expect(said()).toBe('Conversation muted. Its next mails will be archived.')
		);
		await expect.element(bell(0)).toBeInTheDocument();
		await more(reader());
		await item('Unmute the conversation').click();
		await expect.element(fact()).not.toBeInTheDocument();
		await vi.waitFor(() => expect(said()).toBe(UNMUTED));
		// Muting again would archive what the user has put back.
		expect(messages.current?.undo).toBeUndefined();
		expect(undos()).toEqual([]);
	});

	it('undoes a mute that archived nothing', async () => {
		conversation = [1000];
		await open('?mail=1000');
		await expect.element(subject()).toBeVisible();
		rows()[0].focus();
		await press('m');
		await vi.waitFor(() => expect(messages.current?.undo).toBeDefined());
		await press('z');
		await vi.waitFor(() => expect(said()).toBe('Action undone.'));
		await expect.element(fact()).not.toBeInTheDocument();
		expect(undos()).toEqual([]);
	});

	it('mutes with m an open mail the list does not show, missing or held key aside', async () => {
		mails[1] = { ...mails[1], location: 'archive', gone: true };
		conversation = [999];
		await open('?mail=999');
		await expect.element(reader().getByRole('button', { name: 'Archive' })).toBeVisible();
		focusSubject();
		subject()
			.element()
			.dispatchEvent(
				new KeyboardEvent('keydown', { key: 'm', repeat: true, bubbles: true, cancelable: true })
			);
		await press('{Control>}m{/Control}');
		expect(mutes()).toEqual([]);
		await press('m');
		await expect.element(fact()).toBeVisible();
		expect(mutes()).toEqual([[999, true]]);
	});

	it('does nothing with a selection, whose menu does not have it', async () => {
		const screen = await open('?mail=1000');
		await expect.element(reader().getByRole('button', { name: 'Archive' })).toBeVisible();
		await screen.getByRole('button', { name: 'Select' }).click();
		await row(1).click();
		await press('m');
		focusSubject();
		await press('m');
		await more(screen.getByRole('toolbar'));
		await expect.element(item('Lock')).toBeVisible();
		await expect.element(item('Mute the conversation')).not.toBeInTheDocument();
		expect(mutes()).toEqual([]);
	});

	it.each([
		['the server fails', () => (deaf = true), 'The conversation could not be muted.'],
		[
			'the mail has no conversation',
			() => (conversation = []),
			'This mail belongs to no known conversation.'
		]
	])('goes back when %s', async (_, refuse, text) => {
		refuse();
		await open('?mail=999');
		await expect.element(reader().getByRole('button', { name: 'Archive' })).toBeVisible();
		focusSubject();
		await press('m');
		await vi.waitFor(() => expect(said()).toBe(text));
		expect(messages.current?.undo).toBeUndefined();
		await expect.element(bell(1)).not.toBeInTheDocument();
		await expect.element(fact()).not.toBeInTheDocument();
		expect(ids()).toContain(999);
	});

	it('says that unmuting was refused', async () => {
		mails[0] = { ...mails[0], muted: true };
		deaf = false;
		await open();
		rows()[0].focus();
		await press('m');
		await vi.waitFor(() => expect(said()).toBe('The conversation could not be unmuted.'));
		await expect.element(bell(0)).toBeInTheDocument();
	});

	it('brings back the mails the mailbox refused, still muted, with Undo', async () => {
		failed = 2;
		await open();
		rows()[1].focus();
		await press('m');
		await vi.waitFor(() =>
			expect(said()).toBe('2 mails could not be archived. The conversation is still muted.')
		);
		expect(ids().slice(0, 3)).toEqual([1000, 999, 998]);
		await expect.element(bell(1)).toBeInTheDocument();
		await expect.element(bell(2)).toBeInTheDocument();
		failed = 0;
		messages.undo();
		await vi.waitFor(() => expect(said()).toBe('Action undone.'));
		await expect.element(bell(2)).not.toBeInTheDocument();
		expect(mutes()).toHaveLength(2);
	});

	it('says which part of the undo failed', async () => {
		await open();
		rows()[1].focus();
		await press('m');
		await vi.waitFor(() => expect(said()).toBe(MUTED));
		deaf = false;
		await press('z');
		await vi.waitFor(() => expect(said()).toBe('The conversation could not be unmuted.'));
		expect(undos()).toEqual([20]);
		expect(ids().slice(0, 3)).toEqual([1000, 999, 998]);
		await expect.element(bell(1)).toBeInTheDocument();
	});

	/** Holds the next answer about a mute; the server is asked once released. */
	function holdMute() {
		const put = mocks.put.getMockImplementation()!;
		let go!: () => void;
		const wait = new Promise<void>((done) => (go = done));
		mocks.put.mockImplementationOnce(async (...asked: unknown[]) => {
			await wait;
			return put(...asked) as unknown;
		});
		return () => go();
	}

	it('brings nobody back to an inbox that was left before the answer', async () => {
		const screen = await open('?mail=999');
		await expect.element(reader().getByRole('button', { name: 'Archive' })).toBeVisible();
		const answered = holdMute();
		focusSubject();
		await press('m');
		await screen.unmount();
		mocks.goto.mockClear();
		answered();
		await vi.waitFor(() => expect(said()).toBe(MUTED));
		await new Promise((done) => setTimeout(done, 50));
		expect(mocks.goto).not.toHaveBeenCalled();
		// It can still be undone.
		messages.undo();
		await vi.waitFor(() => expect(undos()).toEqual([20]));
	});

	it('asks once for two mails of a conversation, and still undoes it all', async () => {
		await open();
		const answered = holdMute();
		rows()[1].focus();
		await press('m');
		rows()[2].focus();
		await press('m');
		answered();
		await vi.waitFor(() => expect(said()).toBe(MUTED));
		await new Promise((done) => setTimeout(done, 50));
		expect(mutes()).toEqual([[999, true]]);
		expect(said()).toBe(MUTED);
		await press('z');
		await vi.waitFor(() => expect(undos()).toEqual([20]));
	});

	it('mutes another conversation once the first has its answer', async () => {
		await open();
		const answered = holdMute();
		rows()[1].focus();
		await press('m');
		rows()[3].focus();
		await press('m');
		expect(mutes()).toEqual([[999, true]]);
		conversation = [999];
		answered();
		await vi.waitFor(() =>
			expect(mutes()).toEqual([
				[999, true],
				[996, true]
			])
		);
	});

	it('leaves its Undo to an action done before the answer, then shows its own', async () => {
		await open();
		const answered = holdMute();
		rows()[1].focus();
		await press('m');
		rows()[3].focus();
		await press('e');
		expect(said()).toBe('Mail archived.');
		answered();
		await vi.waitFor(() => expect(ids()).not.toContain(998));
		expect(said()).toBe('Mail archived.');
		expect(messages.current?.undo).toBeDefined();
		messages.hide();
		expect(said()).toBe(MUTED);
		messages.undo();
		await vi.waitFor(() => expect(undos()).toEqual([21]));
	});

	it('puts the mails back only once the conversation is unmuted', async () => {
		await open();
		rows()[1].focus();
		await press('m');
		await vi.waitFor(() => expect(said()).toBe(MUTED));
		const answered = holdMute();
		await press('z');
		// On screen at once.
		await vi.waitFor(() => expect(ids().slice(0, 3)).toEqual([1000, 999, 998]));
		await new Promise((done) => setTimeout(done, 50));
		expect(undos()).toEqual([]);
		// An unmute is on its way: the key does not cross it.
		rows()[1].focus();
		await press('m');
		expect(mutes()).toHaveLength(2);
		answered();
		await vi.waitFor(() => expect(undos()).toEqual([20]));
		await vi.waitFor(() => expect(said()).toBe('Action undone.'));
	});

	it('says that the mails could not be put back, once unmuted', async () => {
		await open();
		rows()[1].focus();
		await press('m');
		await vi.waitFor(() => expect(said()).toBe(MUTED));
		failed = 2;
		await press('z');
		await vi.waitFor(() => expect(said()).toBe('2 mails could not be put back.'));
	});

	it('changes the open mail when it is another one of the conversation', async () => {
		await open('?in=everywhere&mail=998');
		await expect.element(reader().getByRole('button', { name: 'Archive' })).toBeVisible();
		await vi.waitFor(() => expect(ids()).toContain(998));
		// The answer alone, not the facts read again.
		const get = mocks.get.getMockImplementation()!;
		mocks.get.mockImplementation((path: string, ...rest: unknown[]) =>
			path === '/api/v1/mails/{id}' ? new Promise(() => {}) : (get(path, ...rest) as unknown)
		);
		rows()[1].focus();
		await press('m');
		await expect.element(fact()).toBeVisible();
		await press('z');
		await expect.element(fact()).not.toBeInTheDocument();
	});

	it('leaves the open mail of another conversation alone, and a held key in the list', async () => {
		await open('?mail=996');
		await expect.element(reader().getByRole('button', { name: 'Archive' })).toBeVisible();
		rows()[1].focus();
		rows()[1].dispatchEvent(
			new KeyboardEvent('keydown', { key: 'm', repeat: true, bubbles: true, cancelable: true })
		);
		expect(mutes()).toEqual([]);
		await press('m');
		await vi.waitFor(() => expect(said()).toBe(MUTED));
		await expect.element(fact()).not.toBeInTheDocument();
		expect(app.page.url.search).toContain('mail=996');
	});

	it('says nothing more of the archiving once undone', async () => {
		held = true;
		failed = 2;
		await open();
		rows()[1].focus();
		await press('m');
		await vi.waitFor(() => expect(said()).toBe(MUTED));
		await press('z');
		await vi.waitFor(() => expect(undos()).toEqual([20]));
		// The archiving failed; its undo did not.
		release(20);
		await new Promise((done) => setTimeout(done, 50));
		expect(said()).toBeUndefined();
		failed = 0;
		release();
		await vi.waitFor(() => expect(said()).toBe('Action undone.'));
		messages.hide();
		expect(said()).toBeUndefined();
	});

	it('is told by its row, rather than that the mail is not sorted', async () => {
		mails[0] = { ...mails[0], tag: null, sorted: false };
		mails[1] = { ...mails[1], tag: null, sorted: false, muted: true };
		await open();
		await expect.element(row(0).getByText('Not sorted')).toBeVisible();
		await expect.element(bell(1)).toBeInTheDocument();
		await expect.element(row(1).getByText('Not sorted')).not.toBeInTheDocument();
	});

	it('takes an unmuted conversation out of the muted ones, but the open mail', async () => {
		mails = mails.slice(0, 3).map((mail) => ({ ...mail, muted: true, location: 'archive' }));
		await open('?in=everywhere&is=muted&mail=1000');
		await vi.waitFor(() => expect(ids()).toEqual([1000, 999, 998]));
		await expect.element(fact()).toBeVisible();
		focusSubject();
		await press('m');
		await vi.waitFor(() => expect(said()).toBe(UNMUTED));
		// The server announces it.
		release();
		await vi.waitFor(() => expect(ids()).toEqual([1000]), 3000);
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

describe('grouped by conversation', () => {
	const group = () => browser.getByRole('button', { name: 'Group by conversation' });
	/** The first row holds the mails 1000, 999 and 998; the next one, 997, is a hidden spam. */
	async function grouped(search = '') {
		localStorage.setItem('unified-mailbox.grouped', 'true');
		app.arrive(search);
		await render(Page);
		await expect.element(row(0)).toBeVisible();
	}
	const reads = () =>
		mocks.post.mock.calls
			.filter(([path]) => path === '/api/v1/mails/read')
			.map(([, asked]) => (asked as { body: unknown }).body);

	it('is asked for with a button, and remembered', async () => {
		await render(Page);
		await expect.element(group()).toHaveAttribute('aria-pressed', 'false');
		await vi.waitFor(() => expect(ids().slice(0, 3)).toEqual([1000, 999, 998]));
		await group().click();
		await expect.element(group()).toHaveAttribute('aria-pressed', 'true');
		await vi.waitFor(() => expect(ids().slice(0, 2)).toEqual([1000, 996]));
		await expect.element(browser.getByText('50 conversations', { exact: true })).toBeVisible();
		expect(localStorage.getItem('unified-mailbox.grouped')).toBe('true');
		await group().click();
		await vi.waitFor(() => expect(ids().slice(0, 3)).toEqual([1000, 999, 998]));
		await expect.element(browser.getByText('52 mails', { exact: true })).toBeVisible();
		expect(localStorage.getItem('unified-mailbox.grouped')).toBe('false');
	});

	it('says who wrote and how many mails there are, only when there are several', async () => {
		mails[0] = { ...mails[0], sender_name: 'Ann' };
		mails[1] = { ...mails[1], sent: true };
		mails[2] = { ...mails[2], sender_name: 'Bob' };
		await grouped();
		await expect.element(row(0)).toMatchTextContent(/Bob, Ann, You/);
		await expect.element(row(0)).toMatchTextContent(/3 mails in the conversation/);
		await expect.element(row(1)).not.toMatchTextContent(/in the conversation/);
	});

	it('says that a name made only of marks of direction is unknown', async () => {
		mails[0] = { ...mails[0], sender_name: '\u202e' };
		mails[1] = { ...mails[1], sender_name: 'Bob' };
		mails[2] = { ...mails[2], sender_name: 'Bob' };
		await grouped();
		await expect.element(row(0)).toMatchTextContent(/Bob, \(unknown sender\)/);
	});

	it('names the user only when they wrote', async () => {
		mails = mails.map((mail) => ({ ...mail, sent: false, sender_name: 'Ann' }));
		await grouped();
		await expect.element(row(0)).toMatchTextContent(/Ann.*3 mails/s);
		await expect.element(row(0)).not.toMatchTextContent(/You/);
	});

	it('is bold while one of its mails is unread, and shows a lock on any of them', async () => {
		mails = mails.map((mail, at) => ({ ...mail, is_read: at !== 2, locked: at === 1 }));
		await grouped();
		await expect.element(row(0)).toMatchTextContent(/Unread.*Locked/s);
		await expect.element(row(1)).not.toMatchTextContent(/Unread|Locked/);
	});

	it('archives the mails of the row, says how many, and puts them back', async () => {
		await grouped();
		row(0).element().focus();
		await userEvent.keyboard('e');
		expect(moves()).toEqual([{ ids: [1000, 999, 998], to: 'archive' }]);
		expect(ids()[0]).toBe(996);
		expect(said()).toMatch(/^3 mails/);
		await userEvent.keyboard('z');
		await vi.waitFor(() => expect(ids().slice(0, 2)).toEqual([1000, 996]));
	});

	it('leaves alone the mails that the filters left out', async () => {
		mails[1] = { ...mails[1], location: 'archive' };
		await grouped();
		row(0).element().focus();
		await userEvent.keyboard('#');
		expect(moves()).toEqual([{ ids: [1000, 998], to: 'trash' }]);
	});

	it('marks and locks what the row still needs', async () => {
		mails = mails.map((mail, at) => ({ ...mail, is_read: at === 0, locked: at === 1 }));
		await grouped();
		row(0).element().focus();
		await userEvent.keyboard('u');
		expect(reads()).toEqual([{ ids: [999, 998], read: true }]);
		await userEvent.keyboard('v');
		expect(locks()).toEqual([[[1000, 998], true]]);
	});

	it('acts on every mail of the rows selected, and counts the rows', async () => {
		await grouped();
		row(0).element().focus();
		await userEvent.keyboard('xjx');
		await expect.element(browser.getByText('2 selected')).toBeVisible();
		await userEvent.keyboard('e');
		expect(moves()).toEqual([{ ids: [1000, 999, 998, 996], to: 'archive' }]);
	});

	it('mutes the whole row at once', async () => {
		// Locked, they are not archived: the server does not name them.
		mails = mails.map((mail) => ({ ...mail, locked: true, muted: false }));
		await grouped();
		row(0).element().focus();
		await userEvent.keyboard('m');
		await vi.waitFor(() => expect(said()).toBeTruthy());
		expect(mutes()).toEqual([[1000, true]]);
		await expect.element(row(0)).toMatchTextContent(/Muted/i);
		await userEvent.keyboard('m');
		await vi.waitFor(() => expect(mutes()).toHaveLength(2));
		await expect.element(row(0)).not.toMatchTextContent(/Muted/i);
	});

	it('moves only the open mail from the reader, then opens the next of its row', async () => {
		await grouped('?mail=1000');
		await expect.element(row(0)).toHaveAttribute('aria-current', 'true');
		await expect.element(subject()).toBeVisible();
		(subject().element() as HTMLElement).focus();
		await userEvent.keyboard('e');
		expect(moves()).toEqual([{ ids: [1000], to: 'archive' }]);
		await vi.waitFor(() => expect(app.page.url.search).toContain('mail=999'));
		expect(ids().slice(0, 2)).toEqual([999, 996]);
		await expect.element(row(0)).toHaveAttribute('aria-current', 'true');
	});

	it('moves only the mail on its way from the reader, then opens the next of its row', async () => {
		await grouped();
		let arrive!: () => void;
		const there = new Promise<void>((done) => (arrive = done));
		mocks.goto.mockImplementation(async (...asked: Parameters<typeof app.navigate>) => {
			await there;
			await app.navigate(...asked);
		});
		await row(0).click();
		(document.activeElement as HTMLElement).blur();
		await userEvent.keyboard('e');
		expect(moves()).toEqual([{ ids: [1000], to: 'archive' }]);
		arrive();
		await vi.waitFor(() => expect(app.page.url.search).toContain('mail=999'));
		expect(ids().slice(0, 2)).toEqual([999, 996]);
	});

	it('marks the row of any of its mails as the open one, and goes on from it', async () => {
		await grouped('?mail=998');
		await expect.element(row(0)).toHaveAttribute('aria-current', 'true');
		row(0).element().focus();
		await userEvent.keyboard('j');
		await vi.waitFor(() => expect(app.page.url.search).toContain('mail=996'));
	});

	it('acts on every mail of the row from its buttons', async () => {
		mails = mails.map((mail, at) => ({ ...mail, is_read: at === 0, locked: at === 0 }));
		await grouped();
		await userEvent.hover(row(0));
		const button = (name: string) => row(0).getByRole('button', { name, exact: true });
		await button('Lock').click();
		expect(locks()).toEqual([[[999, 998], true]]);
		await expect.element(button('Unlock')).toBeInTheDocument();
		await button('Mark as read').click();
		expect(reads()).toEqual([{ ids: [999, 998], read: true }]);
		await button('Archive').click();
		expect(moves()).toEqual([{ ids: [1000, 999, 998], to: 'archive' }]);
	});

	it('acts on the open mail alone before its facts are there', async () => {
		const facts = mocks.get.getMockImplementation()!;
		mocks.get.mockImplementation((path: string, options) =>
			path === '/api/v1/mails/{id}' ? new Promise(() => {}) : (facts(path, options) as unknown)
		);
		await grouped('?mail=999');
		(document.activeElement as HTMLElement | null)?.blur();
		await userEvent.keyboard('e');
		expect(moves()).toEqual([{ ids: [999], to: 'archive' }]);
	});

	it('mutes the other mails of the row too, and unmutes them', async () => {
		// Locked, they stay in the inbox, and the server does not name them.
		mails = mails.map((mail) => ({ ...mail, locked: true, muted: false }));
		await grouped('?mail=1000');
		await expect.element(subject()).toBeVisible();
		row(0).element().focus();
		await userEvent.keyboard('m');
		await vi.waitFor(() => expect(mutes()).toEqual([[1000, true]]));
		await vi.waitFor(() => expect(said()).toBeTruthy());
		await userEvent.keyboard('z');
		await vi.waitFor(() => expect(mutes()).toHaveLength(2));
		await expect.element(row(0)).not.toMatchTextContent(/Muted/i);
		await userEvent.keyboard('m');
		await vi.waitFor(() => expect(mutes()).toHaveLength(3));
		// The newest leaves: what the row says is of the others.
		(subject().element() as HTMLElement).focus();
		await userEvent.keyboard('e');
		await vi.waitFor(() => expect(ids()[0]).toBe(999));
		await expect.element(row(0)).toMatchTextContent(/Muted/i);
	});

	it('unmutes a row of which one mail only shows as muted', async () => {
		mails = mails.map((mail, at) => ({ ...mail, muted: at === 1 }));
		await grouped();
		await expect.element(row(0)).toMatchTextContent(/Muted/i);
		row(0).element().focus();
		await userEvent.keyboard('m');
		await vi.waitFor(() => expect(mutes()).toEqual([[1000, false]]));
	});

	it('shows and settles the state of an older mail, and warns of its phishing', async () => {
		mails = mails.map((mail, at) => ({
			...mail,
			muted: false,
			to_reply: at === 1,
			is_phishing: at === 2,
			tag: at === 2 ? 'spam' : 'work'
		}));
		await grouped('?spam=shown');
		await expect.element(row(0)).toMatchTextContent(/To reply.*Phishing/s);
		await expect.element(row(1)).not.toMatchTextContent(/To reply|Phishing/);
		row(0).element().focus();
		await userEvent.keyboard('d');
		const settled = mocks.post.mock.calls.filter(([path]) => path === '/api/v1/mails/settle');
		expect(settled.map(([, asked]) => (asked as { body: unknown }).body)).toEqual([
			{ ids: [999], settled: true }
		]);
	});

	it('keeps a row selected when its newest mail leaves', async () => {
		await grouped('?mail=1000');
		await expect.element(subject()).toBeVisible();
		row(0).element().focus();
		await userEvent.keyboard('x');
		await expect.element(browser.getByText('1 selected')).toBeVisible();
		await reader().getByRole('button', { name: 'Archive', exact: true }).click();
		await vi.waitFor(() => expect(ids()[0]).toBe(999));
		await expect.element(browser.getByText('1 selected')).toBeVisible();
		await expect.element(row(0).getByRole('checkbox')).toBeChecked();
		await row(0).getByRole('checkbox').click();
		await expect.element(browser.getByText('0 selected')).toBeVisible();
	});

	it('selects every row, and says how many', async () => {
		await grouped();
		await browser.getByRole('button', { name: 'Select', exact: true }).click();
		const all = browser.getByRole('checkbox', { name: 'Select all' });
		await all.click();
		await expect.element(browser.getByText('50 selected')).toBeVisible();
		await expect.element(browser.getByRole('checkbox', { name: 'Unselect all' })).toBeChecked();
	});

	it('opens the mail that follows the one that left, in its row then in the next', async () => {
		await grouped('?mail=999');
		await expect.element(subject()).toBeVisible();
		for (const [left, next] of [
			[999, 998],
			[998, 1000],
			[1000, 996]
		]) {
			await vi.waitFor(() => expect(app.page.url.search).toContain(`mail=${left}`));
			await expect.element(reader().getByRole('button', { name: 'Archive' })).toBeEnabled();
			await reader().getByRole('button', { name: 'Archive', exact: true }).click();
			await vi.waitFor(() => expect(app.page.url.search).toContain(`mail=${next}`));
		}
		expect(moves().map((move) => move.ids)).toEqual([[999], [998], [1000]]);
	});

	it('is switched around the open mail, which stays', async () => {
		app.arrive('?mail=999');
		await render(Page);
		await expect.element(row(1)).toHaveAttribute('aria-current', 'true');
		await group().click();
		await vi.waitFor(() => expect(ids().slice(0, 2)).toEqual([1000, 996]));
		await expect.element(row(0)).toHaveAttribute('aria-current', 'true');
		expect(app.page.url.search).toBe('?mail=999');
		await group().click();
		await vi.waitFor(() => expect(ids()[1]).toBe(999));
		await expect.element(row(1)).toHaveAttribute('aria-current', 'true');
	});

	it.each([
		[99, 'Show 50 conversations'],
		[3, 'Show 1 conversation'],
		[0, 'No conversation']
	])('says in the filters, with the first %d mails, "%s"', async (kept, name) => {
		mails = mails.slice(0, kept);
		localStorage.setItem('unified-mailbox.grouped', 'true');
		await render(Page);
		await browser.getByRole('button', { name: 'Filters', exact: true }).click();
		await expect.element(browser.getByRole('button', { name, exact: true })).toBeVisible();
	});
});

describe('always accepting a sender', () => {
	const DONE = '@example.com is now always accepted.';
	/** From the menu of the open mail, to the end of the dialog. */
	async function accept(search: string, name = 'Always accept') {
		const screen = await open(search);
		await expect.element(subject()).toBeVisible();
		await reader().getByRole('button', { name: 'More actions' }).click();
		await browser.getByRole('menuitem', { name: 'Always accept the sender' }).click();
		await browser.getByRole('dialog').getByRole('button', { name }).click();
		return screen;
	}
	const JUNK = '?in=junk&spam=shown&mail=500';

	it('takes the mail out of the junk at once, and puts it back', async () => {
		held = true;
		await accept(JUNK);
		await vi.waitFor(() => expect(said()).toBe(`${DONE} 2 mails moved to the inbox.`));
		expect(ids()).not.toContain(500);
		messages.undo();
		release();
		await vi.waitFor(() => expect(said()).toBe('Action undone.'));
		await vi.waitFor(() => expect(ids()).toContain(500));
		expect(undos()).toEqual([20]);
	});

	it('counts the failures among all the mails, and keeps Undo', async () => {
		failed = 1;
		await accept(JUNK);
		await vi.waitFor(() =>
			expect(said()).toBe(`${DONE} Mail moved to the inbox. 1 mail could not be moved.`)
		);
		expect(messages.current?.undo).toBeDefined();
	});

	it('undoes it even when every mail failed: the sender is accepted all the same', async () => {
		failed = 2;
		await accept(JUNK);
		await vi.waitFor(() => expect(said()).toBe(`${DONE} 2 mails could not be moved.`));
		await vi.waitFor(() => expect(ids()).toContain(500));
		messages.undo();
		await vi.waitFor(() => expect(undos()).toEqual([20]));
	});

	it('offers no Undo when the sender was accepted already and no mail moved', async () => {
		trusting = { ...trusting, trusted: true };
		failed = 2;
		await accept(JUNK, 'Move to inbox');
		await vi.waitFor(() => expect(said()).toBe('2 mails could not be moved.'));
		expect(messages.current?.undo).toBeUndefined();
	});

	it('leaves the Undo of a later action on screen, and comes after it', async () => {
		let take = () => {};
		accepting = new Promise<void>((resolve) => (take = resolve));
		await accept('?mail=999');
		await row(3).hover();
		await row(3).getByRole('button', { name: 'Archive' }).click();
		expect(said()).toBe('Mail archived.');
		take();
		// Its job is followed from the moment its message is there.
		await vi.waitFor(() =>
			expect(mocks.get).toHaveBeenCalledWith('/api/v1/jobs/{id}', { params: { path: { id: 20 } } })
		);
		expect(said()).toBe('Mail archived.');
		messages.hide();
		expect(said()).toMatch(DONE);
	});

	it('still says it, with Undo, once the inbox is left', async () => {
		let take = () => {};
		accepting = new Promise<void>((resolve) => (take = resolve));
		const screen = await accept(JUNK);
		await screen.unmount();
		take();
		await vi.waitFor(() => expect(said()).toBe(`${DONE} 2 mails moved to the inbox.`));
		messages.undo();
		await vi.waitFor(() => expect(undos()).toEqual([20]));
	});

	it('says why the server refused, and moves nothing', async () => {
		refusal = 'sender_not_verified';
		await accept(JUNK);
		await vi.waitFor(() => expect(said()).toBe('The sender of this mail is not verified.'));
		expect(ids()).toContain(500);
	});

	it('does not move a mail that is out of the junk', async () => {
		trusting = { ...trusting, rescues_mail: false };
		await accept('?in=trash&mail=499');
		await vi.waitFor(() => expect(said()).toBe(`${DONE} Mail moved to the inbox.`));
		expect(ids()).toContain(499);
	});

	it('is not in the menu of a selection', async () => {
		const screen = await open();
		await screen.getByRole('button', { name: 'Select', exact: true }).click();
		await row(0).click({ position: { x: 150, y: 20 } });
		await screen.getByRole('button', { name: 'More actions' }).click();
		await expect
			.element(browser.getByRole('menuitem', { name: 'Spam', exact: true }))
			.toBeVisible();
		await expect
			.element(browser.getByRole('menuitem', { name: 'Always accept the sender' }))
			.not.toBeInTheDocument();
	});

	it('leaves a mail of the inbox where it is, and still undoes', async () => {
		trusting = { ...trusting, rescues_mail: false, others: 0 };
		await accept('?mail=999');
		await vi.waitFor(() => expect(said()).toBe(DONE));
		expect(ids()).toContain(999);
		expect(app.page.url.search).toContain('mail=999');
		messages.undo();
		await vi.waitFor(() => expect(said()).toBe('Action undone.'));
		expect(undos()).toEqual([20]);
	});

	it('says when the undo did not start, with no mail to put back either', async () => {
		stuck = true;
		trusting = { ...trusting, rescues_mail: false, others: 0 };
		await accept('?mail=999');
		await vi.waitFor(() => expect(said()).toBe(DONE));
		messages.undo();
		await vi.waitFor(() => expect(said()).toBe('The action could not be undone.'));
	});
});

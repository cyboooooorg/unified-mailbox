import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { page as browser, userEvent } from 'vitest/browser';
import { render } from 'vitest-browser-svelte';
import { conversationOf, folders, inventedMails, mailPage, tags } from '../../../e2e/mails';
import type { components } from '../../lib/api/schema';
import { locale } from '../../lib/i18n/locale.svelte';
import * as app from '../../lib/reader/fixtures-app.svelte';
import { messages } from '../../lib/ui';
import '../../lib/ui/tokens.css';
import Page from './+page.svelte';

type Schemas = components['schemas'];
type Mail = Schemas['MailDto'];
interface Asked {
	params?: { path: { id: number }; query?: Record<string, string | number | boolean | string[]> };
	body?: Partial<
		Schemas['CorrectTagRequest'] &
			Schemas['FlagPhishingRequest'] &
			Schemas['ConfirmSpamRequest'] &
			Schemas['LeaveOutRequest'] &
			Schemas['SettleRequest']
	>;
}

const mocks = vi.hoisted(() => ({ goto: vi.fn(), get: vi.fn(), put: vi.fn(), post: vi.fn() }));
vi.mock('$app/navigation', () => ({ goto: mocks.goto }));
vi.mock('$app/state', () => import('../../lib/reader/fixtures-app.svelte'));
vi.mock('../../lib/api/app', () => ({
	api: { GET: mocks.get, PUT: mocks.put, POST: mocks.post }
}));
vi.mock('../../lib/auth/session.svelte', () => ({ session: { signedIn: true } }));
const listeners = vi.hoisted(() => new Set<{ onEvent(event: { type: string }): void }>());
vi.mock('../../lib/events/hub.svelte', () => ({
	events: {
		subscribe(listener: { onEvent(event: { type: string }): void }) {
			listeners.add(listener);
			return () => listeners.delete(listener);
		}
	}
}));
const announce = () => {
	for (const listener of [...listeners]) listener.onEvent({ type: 'mails_changed' });
};

let mails: Mail[];
/** The mails in a state, and which one. */
let inventedStates: Map<number, Partial<Mail>>;
const EARLIER = 7;
let back: ReturnType<typeof vi.spyOn>;
/** The server refuses every correction. */
let refused: boolean;
/** The corrections get no answer; `applied`: the server made them all the same. */
let broken: 'before' | 'applied' | null;
/** What the server says of a mail beside its row. */
let detail: Partial<Schemas['MailDetailDto']>;
/** What the audit log has about the open mail. */
let logged: Schemas['AuditEntryDto'][];
/** Each correction asked for, in order. */
let sent: unknown[];
/** The corrections wait here while it is an array. */
let held: (() => void)[] | null;

const answer = (data: unknown, status = 200) => ({ data, response: { status, ok: status < 400 } });
const change = (ids: number[], over: Partial<Mail>) => {
	mails = mails.map((mail) => (ids.includes(mail.id) ? { ...mail, ...over } : mail));
};

async function correct(path: string, asked: Asked) {
	const lost = broken;
	if (lost === 'before') {
		if (held) await new Promise<void>((done) => held!.push(done));
		throw new TypeError('invented');
	}
	const given = await apply(path, asked);
	if (lost) throw new TypeError('invented');
	return given;
}
async function apply(path: string, { params, body = {} }: Asked) {
	const id = params?.path.id ?? 0;
	sent.push([path.split('/').at(-1), ...(id ? [id] : []), body]);
	if (held) await new Promise<void>((done) => held!.push(done));
	if (refused) return answer(undefined, 503);
	if (path.endsWith('/confirm-spam')) {
		const { ids = [], confirmed = true } = body;
		const changed = mails
			.filter((mail) => ids.includes(mail.id) && mail.location === 'junk')
			.filter((mail) => mail.spam_confirmed !== confirmed)
			.map((mail) => mail.id);
		change(changed, { spam_confirmed: confirmed });
		return answer({ changed });
	}
	if (path.endsWith('/leave-out')) {
		const { ids = [], left_out = true } = body;
		const changed = mails
			.filter((mail) => ids.includes(mail.id) && mail.location !== 'sent')
			.filter((mail) => mail.left_out !== left_out)
			.map((mail) => mail.id);
		change(changed, { left_out });
		return answer({ changed });
	}
	if (path.endsWith('/settle')) {
		const { ids = [], settled = true } = body;
		for (const id of ids) {
			const was = inventedStates.get(id);
			if (was) change([id], settled ? { to_reply: false, waiting: false } : was);
		}
		// With an earlier mail of the conversation, that no list says to reply.
		return answer({ changed: settled ? [...ids, EARLIER] : ids });
	}
	const { tag: before, is_phishing } = mails.find((mail) => mail.id === id)!;
	if (path.endsWith('/phishing')) {
		change([id], { is_phishing: body.phishing });
		return answer(undefined, 204);
	}
	const { tag = null } = body;
	const flag = body.is_phishing ?? (tag === 'spam' && is_phishing);
	change([id], { tag, sorted: tag !== null, is_phishing: flag });
	return answer({ before: { tag: before, is_phishing } });
}

beforeEach(async () => {
	mails = inventedMails(Date.now());
	inventedStates = new Map();
	refused = false;
	broken = null;
	detail = {};
	logged = [];
	sent = [];
	held = null;
	mocks.goto.mockReset().mockImplementation(app.navigate);
	back = vi.spyOn(history, 'go').mockImplementation((by) => app.go(by!));
	const write = (path: string, asked: Asked) => {
		if (/\/(tag|phishing|confirm-spam|leave-out|settle)$/.test(path)) return correct(path, asked);
		if (path.endsWith('/lock')) {
			change([asked.params!.path.id], asked.body as Partial<Mail>);
			return Promise.resolve(answer({ mailbox: 'written' }));
		}
		return Promise.resolve(answer(undefined, path.endsWith('/view') ? 500 : 204));
	};
	mocks.put.mockReset().mockImplementation(write);
	mocks.post.mockReset().mockImplementation(write);
	mocks.get.mockReset().mockImplementation((path: string, options?: Asked) => {
		const give = (): unknown => {
			if (path === '/api/v1/accounts') return { accounts: [], connectable: [] };
			if (path === '/api/v1/tags') return tags;
			if (path === '/api/v1/folders') return folders;
			if (path === '/api/v1/audit') return { items: logged, next_before: null };
			if (path === '/api/v1/mails/{id}/conversation')
				return conversationOf(mails, options!.params!.path.id);
			if (path === '/api/v1/mails/{id}') {
				const mail = mails.find((one) => one.id === options!.params!.path.id);
				return { ...mail, text: 'Invented', formatted: false, corrected: null, ...detail };
			}
			const query = new URLSearchParams();
			for (const [key, value] of Object.entries(options?.params?.query ?? {}))
				for (const one of [value].flat()) query.append(key, String(one));
			return mailPage(mails, query);
		};
		return Promise.resolve(answer(give()));
	});
	while (messages.current) messages.hide();
	locale.set('en');
	await browser.viewport(1100, 800);
	window.scrollTo(0, 0);
	await userEvent.unhover(document.body);
});
afterEach(() => void vi.restoreAllMocks());

const rows = () => [...document.querySelectorAll('article')];
const ids = () => rows().map((row) => Number(row.dataset.id));
const row = (at: number) => browser.getByRole('article').nth(at);
const reader = () => browser.getByRole('region').last();
const filed = () => reader().getByRole('button', { name: /: change the tag$/ });
const tag = (name: string) => browser.getByRole('menuitemradio', { name, exact: true });
const item = (name: string) => browser.getByRole('menuitem', { name, exact: true });
const more = (within: { getByRole: typeof browser.getByRole }) =>
	within.getByRole('button', { name: 'More actions' }).click();
const said = () => messages.current?.text;
const press = (keys: string) => userEvent.keyboard(keys);

/** The inbox with this mail open; 1000 is important, 999 personal, 500 a spam of the junk. */
async function reading(id: number, search = '?') {
	app.arrive(`${search}${search === '?' ? '' : '&'}mail=${id}`);
	const screen = await render(Page);
	await expect.element(row(0)).toBeVisible();
	await expect.element(filed()).toBeVisible();
	return screen;
}
/** A menu acts in a task of its own, once closed: an Undo sent before would be of the action before. */
async function acted(chosen: ReturnType<typeof item>) {
	await expect.element(chosen).not.toBeInTheDocument();
	await new Promise((done) => setTimeout(done));
}
async function choose(name: string) {
	await filed().click();
	await tag(name).click();
	await acted(tag(name));
}

describe('the tag', () => {
	it('changes at once, in the mail and its row, and Undo sends back what it was', async () => {
		await reading(1000);
		held = [];
		await choose('Work');
		await expect.element(filed()).toHaveAccessibleName('Work: change the tag');
		await expect.element(row(0)).toMatchTextContent(/Work/);
		expect(said()).toBe('Tag: Work.');
		await vi.waitFor(() => expect(held).toHaveLength(1));
		held.pop()!();
		held = null;
		await press('z');
		await expect.element(filed()).toHaveAccessibleName('Important: change the tag');
		await vi.waitFor(() => expect(said()).toBe('Action undone.'));
		expect(sent).toEqual([
			['tag', 1000, { tag: 'work' }],
			['tag', 1000, { tag: 'important', is_phishing: false }]
		]);
	});

	it('clears the phishing flag, which Undo gives back', async () => {
		await reading(997, '?spam=shown');
		await expect.element(reader().getByRole('note')).toBeVisible();
		await choose('Work');
		await expect.element(reader().getByRole('note')).not.toBeInTheDocument();
		await vi.waitFor(() => expect(sent).toHaveLength(1));
		messages.undo();
		await expect.element(reader().getByRole('note')).toBeVisible();
		await vi.waitFor(() =>
			expect(sent[1]).toEqual(['tag', 997, { tag: 'spam', is_phishing: true }])
		);
	});

	it('is given to a mail that was not sorted, and taken back', async () => {
		await reading(994);
		await expect.element(filed()).toHaveAccessibleName('Not sorted: change the tag');
		await choose('Work');
		await vi.waitFor(() => expect(sent).toHaveLength(1));
		messages.undo();
		await expect.element(filed()).toHaveAccessibleName('Not sorted: change the tag');
		await vi.waitFor(() =>
			expect(sent[1]).toEqual(['tag', 994, { tag: null, is_phishing: false }])
		);
	});

	it('says that a mail of the junk stays there', async () => {
		await reading(500, '?in=junk');
		await choose('Work');
		expect(said()).toBe('Tag: Work. The mail stays in the junk.');
	});

	it('asks nothing for the tag it has', async () => {
		await reading(1000);
		await choose('Important');
		await expect.element(tag('Work')).not.toBeInTheDocument();
		expect(sent).toEqual([]);
		expect(said()).toBeUndefined();
	});

	it('comes back when the server refuses, without Undo', async () => {
		refused = true;
		await reading(1000);
		await choose('Work');
		await vi.waitFor(() => expect(said()).toBe('The tag could not be changed.'));
		expect(messages.current?.undo).toBeUndefined();
		await expect.element(filed()).toHaveAccessibleName('Important: change the tag');
		await expect.element(row(0)).toMatchTextContent(/Important/);
	});

	it('comes back when the server refuses, even if the mail cannot be read again', async () => {
		await reading(1000);
		refused = true;
		mocks.get.mockResolvedValue(answer(undefined, 503));
		await choose('Work');
		await vi.waitFor(() => expect(said()).toBe('The tag could not be changed.'));
		await expect.element(filed()).toHaveAccessibleName('Important: change the tag');
	});

	it('says that Undo was refused', async () => {
		await reading(1000);
		await choose('Work');
		await vi.waitFor(() => expect(mails[0].tag).toBe('work'));
		refused = true;
		messages.undo();
		await vi.waitFor(() => expect(said()).toBe('The tag could not be changed.'));
		await expect.element(filed()).toHaveAccessibleName('Work: change the tag');
	});

	it('undone before the answer, waits for it and says nothing more of it', async () => {
		await reading(1000);
		held = [];
		await choose('Work');
		await vi.waitFor(() => expect(held).toHaveLength(1));
		messages.undo();
		await expect.element(filed()).toHaveAccessibleName('Important: change the tag');
		expect(sent).toHaveLength(1);
		held[0]();
		await vi.waitFor(() => expect(sent).toHaveLength(2));
		held[1]();
		await vi.waitFor(() => expect(said()).toBe('Action undone.'));
		expect(mails[0].tag).toBe('important');
	});

	it('undone before a refusal, asks nothing more', async () => {
		await reading(1000);
		held = [];
		refused = true;
		await choose('Work');
		await vi.waitFor(() => expect(held).toHaveLength(1));
		messages.undo();
		held[0]();
		await vi.waitFor(() => expect(said()).toBe('Action undone.'));
		expect(sent).toHaveLength(1);
		await expect.element(filed()).toHaveAccessibleName('Important: change the tag');
	});

	it('ends on the last of two quick choices, whose Undo gives back the first', async () => {
		await reading(1000);
		held = [];
		await choose('Work');
		await choose('Personal');
		await vi.waitFor(() => expect(held).toHaveLength(1));
		await expect.element(filed()).toHaveAccessibleName('Personal: change the tag');
		held[0]();
		await vi.waitFor(() => expect(held).toHaveLength(2));
		await expect.element(filed()).toHaveAccessibleName('Personal: change the tag');
		held[1]();
		await vi.waitFor(() => expect(mails[0].tag).toBe('personal'));
		held = null;
		messages.undo();
		await vi.waitFor(() => expect(mails[0].tag).toBe('work'));
		await expect.element(filed()).toHaveAccessibleName('Work: change the tag');
	});

	it('two refused, the second undone: the mail is what it was, in its row too', async () => {
		await reading(1000, '?tag=important');
		held = [];
		refused = true;
		// Not even its facts can be read.
		const read = mocks.get.getMockImplementation()!;
		mocks.get.mockImplementation((path: string, asked: Asked) =>
			path === '/api/v1/mails/{id}'
				? Promise.resolve(answer(undefined, 503))
				: (read(path, asked) as unknown)
		);
		await choose('Work');
		await choose('Personal');
		await vi.waitFor(() => expect(held).toHaveLength(1));
		messages.undo();
		held[0]();
		await vi.waitFor(() => expect(held).toHaveLength(2));
		// The first is refused, and the screen keeps the last choice.
		await expect.element(filed()).toHaveAccessibleName('Work: change the tag');
		held[1]();
		await vi.waitFor(() => expect(said()).toBe('Action undone.'));
		expect(sent).toHaveLength(2);
		await expect.element(filed()).toHaveAccessibleName('Important: change the tag');
		await expect.element(row(0)).toMatchTextContent(/Important/);
	});

	it('keeps the second of two choices on screen when the first is refused', async () => {
		await reading(1000);
		held = [];
		refused = true;
		await choose('Work');
		await choose('Personal');
		await vi.waitFor(() => expect(held).toHaveLength(1));
		held[0]();
		await vi.waitFor(() => expect(held).toHaveLength(2));
		await expect.element(filed()).toHaveAccessibleName('Personal: change the tag');
		refused = false;
		held[1]();
		await vi.waitFor(() => expect(mails[0].tag).toBe('personal'));
		await expect.element(filed()).toHaveAccessibleName('Personal: change the tag');
	});

	it('refused once another mail is open, changes nothing in that one', async () => {
		await reading(1000);
		held = [];
		refused = true;
		await choose('Work');
		await vi.waitFor(() => expect(held).toHaveLength(1));
		await row(1).click();
		await expect.element(filed()).toHaveAccessibleName('Personal: change the tag');
		mocks.get.mockResolvedValue(answer(undefined, 503));
		held[0]();
		await vi.waitFor(() => expect(said()).toBe('The tag could not be changed.'));
		await expect.element(filed()).toHaveAccessibleName('Personal: change the tag');
	});

	it('undone when its answer was lost, is taken back all the same', async () => {
		await reading(1000);
		held = [];
		broken = 'applied';
		await choose('Work');
		await vi.waitFor(() => expect(held).toHaveLength(1));
		broken = null;
		messages.undo();
		held[0]();
		held = null;
		await vi.waitFor(() => expect(said()).toBe('Action undone.'));
		expect(sent[1]).toEqual(['tag', 1000, { tag: 'important', is_phishing: false }]);
		expect(mails[0].tag).toBe('important');
	});

	it('does not claim an Undo that never left', async () => {
		await reading(1000);
		broken = 'before';
		held = [];
		await choose('Work');
		await vi.waitFor(() => expect(held).toHaveLength(1));
		messages.undo();
		held[0]();
		held = null;
		await vi.waitFor(() => expect(said()).toBe('The tag could not be changed.'));
		await expect.element(filed()).toHaveAccessibleName('Important: change the tag');
	});

	it('shows the stored tag again when its Undo fails and nothing can be read', async () => {
		await reading(1000);
		await choose('Work');
		await vi.waitFor(() => expect(mails[0].tag).toBe('work'));
		await expect.element(filed()).toHaveAccessibleName('Work: change the tag');
		refused = true;
		mocks.get.mockResolvedValue(answer(undefined, 503));
		messages.undo();
		await vi.waitFor(() => expect(said()).toBe('The tag could not be changed.'));
		await expect.element(filed()).toHaveAccessibleName('Work: change the tag');
	});

	it('leaves the phishing flag when it says spam', async () => {
		mails[0] = { ...mails[0], is_phishing: true };
		await reading(1000, '?spam=shown');
		held = [];
		await choose('Spam');
		expect(said()).toBe('Tag: Spam. The mail was not moved.');
		await expect.element(reader().getByRole('note')).toBeVisible();
	});

	it('reads the mail again, which says what it was', async () => {
		await reading(1000);
		detail = { corrected: { from: 'important', by_claude: true } };
		await choose('Work');
		await expect
			.element(reader().getByText('Corrected by you. Claude had said: Important.'))
			.toBeVisible();
	});

	it('leaves its Undo to a later action when it is refused', async () => {
		await reading(1000);
		held = [];
		refused = true;
		await choose('Work');
		await vi.waitFor(() => expect(held).toHaveLength(1));
		await press('v');
		expect(said()).toBe('Mail unlocked. Automatic sorting can move it.');
		held[0]();
		await expect.element(filed()).toHaveAccessibleName('Important: change the tag');
		expect(said()).toBe('Mail unlocked. Automatic sorting can move it.');
		messages.hide();
		expect(said()).toBe('The tag could not be changed.');
	});

	it('answered once the inbox was left, opens and closes nothing', async () => {
		const screen = await reading(1000);
		held = [];
		await choose('Work');
		await vi.waitFor(() => expect(held).toHaveLength(1));
		await screen.unmount();
		mocks.goto.mockClear();
		held[0]();
		held = null;
		messages.undo();
		await vi.waitFor(() => expect(sent).toHaveLength(2));
		await vi.waitFor(() => expect(mails[0].tag).toBe('important'));
		expect(mocks.goto).not.toHaveBeenCalled();
		expect(back).not.toHaveBeenCalled();
	});

	it('takes the mail out of its filter once it is closed', async () => {
		await reading(1000, '?tag=important');
		await expect.poll(ids).toContain(992);
		await choose('Work');
		await vi.waitFor(() => expect(mails[0].tag).toBe('work'));
		await expect.element(filed()).toBeVisible();
		expect(ids()[0]).toBe(1000);
		(filed().element() as HTMLElement).focus();
		await press('{Escape}');
		await vi.waitFor(() => expect(ids()[0]).toBe(992));
	});
});

describe('the key of the tags', () => {
	it('opens them from the list and from the mail, and gives the focus back', async () => {
		await reading(1000);
		rows()[0].focus();
		await press('l');
		await expect.element(tag('Important')).toBeVisible();
		await press('{Escape}');
		await expect.element(tag('Important')).not.toBeInTheDocument();
		await vi.waitFor(() => expect(document.activeElement).not.toBe(document.body));
		(browser.getByRole('heading', { level: 1 }).last().element() as HTMLElement).focus();
		await press('l');
		await expect.element(tag('Important')).toBeVisible();
		await press('{Home}{ArrowDown}{Enter}');
		await vi.waitFor(() => expect(sent).toHaveLength(1));
	});

	it('does nothing while it is held, nor before the tags are loaded', async () => {
		const read = mocks.get.getMockImplementation()!;
		let load = (): void => {};
		mocks.get.mockImplementation((path: string, asked: Asked) => {
			if (path !== '/api/v1/tags') return read(path, asked) as unknown;
			return new Promise((done) => (load = () => done(answer(tags))));
		});
		app.arrive('?mail=1000');
		await render(Page);
		await expect.element(reader().getByRole('button', { name: 'More actions' })).toBeVisible();
		rows()[0].focus();
		await press('l');
		await more(reader());
		await item('Change tag').click();
		await acted(item('Change tag'));
		load();
		await expect.element(filed()).toBeVisible();
		rows()[0].focus();
		rows()[0].dispatchEvent(
			new KeyboardEvent('keydown', { key: 'l', repeat: true, bubbles: true, cancelable: true })
		);
		await new Promise((done) => setTimeout(done, 100));
		expect(browser.getByRole('menuitemradio').elements()).toHaveLength(0);
	});

	it('does not open them again on the next mail after Back on a phone', async () => {
		await browser.viewport(390, 800);
		app.arrive('');
		await render(Page);
		await row(0).click();
		await filed().click();
		await expect.element(tag('Important')).toBeVisible();
		app.back();
		await expect.element(tag('Important')).not.toBeInTheDocument();
		await row(1).click();
		await expect.element(filed()).toHaveAccessibleName('Personal: change the tag');
		await new Promise((done) => setTimeout(done, 100));
		expect(browser.getByRole('menuitemradio').elements()).toHaveLength(0);
	});

	it('does nothing without an open mail, or with a selection', async () => {
		app.arrive('');
		const screen = await render(Page);
		await expect.element(row(0)).toBeVisible();
		rows()[0].focus();
		await press('l');
		await row(0).click();
		await expect.element(filed()).toBeVisible();
		await screen.getByRole('button', { name: 'Select' }).click();
		await row(1).click();
		await press('l');
		expect(browser.getByRole('menuitemradio').elements()).toHaveLength(0);
	});

	it.each<Partial<Mail>>([{ sent: true }, { gone: true }])(
		'does nothing for a mail nobody can correct: %o',
		async (over) => {
			mails[0] = { ...mails[0], ...over };
			app.arrive('?mail=1000');
			await render(Page);
			await expect.element(reader().getByRole('button', { name: 'More actions' })).toBeVisible();
			rows()[0].focus();
			await press('l');
			// Nor does the list wait for the next mail.
			await press('j');
			await expect.element(filed()).toHaveAccessibleName('Personal: change the tag');
			expect(browser.getByRole('menuitemradio').elements()).toHaveLength(0);
		}
	);
});

describe('phishing', () => {
	it('is cleared from its warning, and Undo flags it again', async () => {
		await reading(997, '?spam=shown');
		await reader().getByRole('button', { name: 'Not phishing' }).click();
		await expect.element(reader().getByRole('note')).not.toBeInTheDocument();
		expect(said()).toBe('No longer marked as phishing.');
		await vi.waitFor(() => expect(sent).toHaveLength(1));
		messages.undo();
		await expect.element(reader().getByRole('note')).toBeVisible();
		await vi.waitFor(() =>
			expect(sent).toEqual([
				['phishing', 997, { phishing: false }],
				['phishing', 997, { phishing: true }]
			])
		);
	});

	it('is reported from the menu, and comes back when refused', async () => {
		refused = true;
		await reading(1000);
		await more(reader());
		await item('Report as phishing').click();
		await vi.waitFor(() => expect(said()).toBe('The phishing mark could not be changed.'));
		await expect.element(reader().getByRole('note')).not.toBeInTheDocument();
		expect(sent).toEqual([['phishing', 1000, { phishing: true }]]);
	});

	it('leaves the list that hides spam once the mail is closed', async () => {
		await reading(1000);
		await more(reader());
		await item('Report as phishing').click();
		await vi.waitFor(() => expect(mails[0].is_phishing).toBe(true));
		expect(said()).toBe('Marked as phishing.');
		await expect.element(reader().getByRole('note')).toBeVisible();
		expect(ids()[0]).toBe(1000);
		await reader().getByRole('button', { name: 'More actions' }).click();
		await press('{Escape}');
		(browser.getByRole('heading', { level: 1 }).last().element() as HTMLElement).focus();
		await press('{Escape}');
		await vi.waitFor(() => expect(ids()[0]).toBe(999));
	});
});

it('undone for phishing, leaves the tag given meanwhile', async () => {
	await reading(1000);
	await more(reader());
	await item('Report as phishing').click();
	await vi.waitFor(() => expect(mails[0].is_phishing).toBe(true));
	change([1000], { tag: 'work' });
	announce();
	await expect.element(filed()).toHaveAccessibleName('Work: change the tag');
	mocks.get.mockResolvedValue(answer(undefined, 503));
	messages.undo();
	await vi.waitFor(() => expect(said()).toBe('Action undone.'));
	await expect.element(filed()).toHaveAccessibleName('Work: change the tag');
});

describe('confirming spam', () => {
	const junk = (id: number, over: Partial<Mail> = {}): Mail => ({
		...mails.find((mail) => mail.id === 500)!,
		id,
		...over
	});

	it('says so in the mail, which stays, and Undo takes it back', async () => {
		await reading(500, '?in=junk');
		await more(reader());
		await item('Confirm spam').click();
		await expect.element(reader().getByText('Confirmed by you.')).toBeVisible();
		expect(said()).toBe('Spam confirmed. It stays in the junk.');
		expect(ids()).toEqual([500]);
		await vi.waitFor(() => expect(sent).toHaveLength(1));
		messages.undo();
		await expect.element(reader().getByText('Confirmed by you.')).not.toBeInTheDocument();
		await vi.waitFor(() =>
			expect(sent).toEqual([
				['confirm-spam', { ids: [500], confirmed: true }],
				['confirm-spam', { ids: [500], confirmed: false }]
			])
		);
		await vi.waitFor(() => expect(said()).toBe('Action undone.'));
	});

	it('says that Undo was refused', async () => {
		await reading(500, '?in=junk');
		await more(reader());
		await item('Confirm spam').click();
		await vi.waitFor(() => expect(mails.find(({ id }) => id === 500)?.spam_confirmed).toBe(true));
		refused = true;
		mocks.get.mockResolvedValue(answer(undefined, 503));
		messages.undo();
		await vi.waitFor(() => expect(said()).toBe('The confirmation could not be taken back.'));
		await expect.element(reader().getByText('Confirmed by you.')).toBeVisible();
	});

	it('undone before the answer, says nothing more of it', async () => {
		await reading(500, '?in=junk');
		change([500], { spam_confirmed: true });
		held = [];
		await more(reader());
		await item('Confirm spam').click();
		await vi.waitFor(() => expect(held).toHaveLength(1));
		messages.undo();
		held[0]();
		await vi.waitFor(() => expect(said()).toBe('Action undone.'));
		// It changed nothing: there is nothing to take back.
		expect(sent).toHaveLength(1);
	});

	it('says that there was nothing to confirm, without Undo', async () => {
		await reading(500, '?in=junk');
		change([500], { spam_confirmed: true });
		await more(reader());
		await item('Confirm spam').click();
		await vi.waitFor(() =>
			expect(said()).toBe('Nothing to confirm: already done, or no longer in the junk.')
		);
		expect(messages.current?.undo).toBeUndefined();
	});

	it('leaves its Undo to a later action when it is refused', async () => {
		await reading(500, '?in=junk');
		held = [];
		refused = true;
		await more(reader());
		await item('Confirm spam').click();
		await vi.waitFor(() => expect(held).toHaveLength(1));
		(browser.getByRole('heading', { level: 1 }).last().element() as HTMLElement).focus();
		await press('v');
		const locked = said();
		expect(locked).toMatch(/^Mail (un)?locked/);
		held[0]();
		await expect.element(reader().getByText('Confirmed by you.')).not.toBeInTheDocument();
		expect(said()).toBe(locked);
		messages.hide();
		expect(said()).toBe('1 mail could not be confirmed as spam.');
	});

	it('takes those of a selection not confirmed yet, and undoes the changed ones', async () => {
		mails.push(junk(498), junk(497, { spam_confirmed: true }), junk(496));
		app.arrive('?in=junk');
		const screen = await render(Page);
		await expect.element(row(3)).toBeVisible();
		await screen.getByRole('button', { name: 'Select' }).click();
		await screen.getByRole('checkbox', { name: 'Select all' }).click();
		// Confirmed elsewhere meanwhile.
		change([496], { spam_confirmed: true });
		await more(screen.getByRole('toolbar'));
		await expect.element(item('Change tag')).not.toBeInTheDocument();
		await expect.element(item('Report as phishing')).not.toBeInTheDocument();
		await item('Confirm spam').click();
		await vi.waitFor(() => expect(said()).toBe('2 spam mails confirmed. They stay in the junk.'));
		await expect.element(screen.getByRole('toolbar')).not.toBeInTheDocument();
		messages.undo();
		await vi.waitFor(() => expect(sent).toHaveLength(2));
		expect(sent).toEqual([
			['confirm-spam', { ids: [500, 498, 496], confirmed: true }],
			['confirm-spam', { ids: [500, 498], confirmed: false }]
		]);
	});

	it('is disabled for a selection with nothing to confirm', async () => {
		app.arrive('');
		const screen = await render(Page);
		await expect.element(row(0)).toBeVisible();
		await screen.getByRole('button', { name: 'Select' }).click();
		await row(0).click();
		await more(screen.getByRole('toolbar'));
		await expect.element(item('Confirm spam')).toHaveAttribute('aria-disabled', 'true');
	});

	it('comes back when the server refuses, without Undo', async () => {
		await reading(500, '?in=junk');
		refused = true;
		mocks.get.mockResolvedValue(answer(undefined, 503));
		await more(reader());
		await item('Confirm spam').click();
		await vi.waitFor(() => expect(said()).toBe('1 mail could not be confirmed as spam.'));
		expect(messages.current?.undo).toBeUndefined();
		await expect.element(reader().getByText('Confirmed by you.')).not.toBeInTheDocument();
	});
});

describe('the statistics', () => {
	const fact = () => reader().getByText('Left out of the statistics.');
	const LEAVE = 'Leave out of statistics';
	const COUNT = 'Count in statistics';
	const failed = 'The statistics could not be changed for 1 mail.';
	async function pick(name: string) {
		await more(reader());
		await item(name).click();
		await acted(item(name));
	}

	it('leave out the open mail, and Undo counts it again', async () => {
		await reading(1000);
		await pick(LEAVE);
		await expect.element(fact()).toBeVisible();
		expect(said()).toBe('Left out of the statistics.');
		await vi.waitFor(() => expect(mails[0].left_out).toBe(true));
		messages.undo();
		await expect.element(fact()).not.toBeInTheDocument();
		await vi.waitFor(() =>
			expect(sent).toEqual([
				['leave-out', { ids: [1000], left_out: true }],
				['leave-out', { ids: [1000], left_out: false }]
			])
		);
		await vi.waitFor(() => expect(said()).toBe('Action undone.'));
	});

	it('count again a mail left out', async () => {
		change([1000], { left_out: true });
		await reading(1000);
		await pick(COUNT);
		await expect.element(fact()).not.toBeInTheDocument();
		expect(said()).toBe('Counted in the statistics again.');
		await vi.waitFor(() => expect(mails[0].left_out).toBe(false));
	});

	it('leave out those of a mixed selection still counted, and Undo only those', async () => {
		change([999], { left_out: true });
		app.arrive('');
		const screen = await render(Page);
		await expect.element(row(2)).toBeVisible();
		await screen.getByRole('button', { name: 'Select' }).click();
		for (const at of [0, 1, 2]) await row(at).click();
		const [first, , third] = ids();
		// Left out elsewhere meanwhile.
		change([third], { left_out: true });
		await more(screen.getByRole('toolbar'));
		await item(LEAVE).click();
		await vi.waitFor(() => expect(said()).toBe('Left out of the statistics.'));
		await expect.element(screen.getByRole('toolbar')).not.toBeInTheDocument();
		messages.undo();
		await vi.waitFor(() =>
			expect(sent).toEqual([
				['leave-out', { ids: [first, third], left_out: true }],
				['leave-out', { ids: [first], left_out: false }]
			])
		);
	});

	it('count again a selection where every mail is left out', async () => {
		change([1000, 999], { left_out: true });
		app.arrive('');
		const screen = await render(Page);
		await expect.element(row(1)).toBeVisible();
		await screen.getByRole('button', { name: 'Select' }).click();
		for (const at of [0, 1]) await row(at).click();
		await more(screen.getByRole('toolbar'));
		await item(COUNT).click();
		await vi.waitFor(() =>
			expect(sent).toEqual([['leave-out', { ids: [1000, 999], left_out: false }]])
		);
		expect(said()).toBe('2 mails counted in the statistics again.');
	});

	it('are as they were when the server refuses, without Undo', async () => {
		await reading(1000);
		refused = true;
		mocks.get.mockResolvedValue(answer(undefined, 503));
		await pick(LEAVE);
		await vi.waitFor(() => expect(said()).toBe(failed));
		expect(messages.current?.undo).toBeUndefined();
		await expect.element(fact()).not.toBeInTheDocument();
	});

	it('stay left out when the server refuses to count again', async () => {
		change([1000], { left_out: true });
		await reading(1000);
		refused = true;
		mocks.get.mockResolvedValue(answer(undefined, 503));
		await pick(COUNT);
		await vi.waitFor(() => expect(said()).toBe(failed));
		await expect.element(fact()).toBeVisible();
	});

	it('say that Undo was refused', async () => {
		await reading(1000);
		await pick(LEAVE);
		await vi.waitFor(() => expect(mails[0].left_out).toBe(true));
		refused = true;
		mocks.get.mockResolvedValue(answer(undefined, 503));
		messages.undo();
		await vi.waitFor(() => expect(said()).toBe(failed));
		await expect.element(fact()).toBeVisible();
	});

	it('are as the server has them once two quick choices are refused', async () => {
		await reading(1000);
		mocks.get.mockResolvedValue(answer(undefined, 503));
		held = [];
		refused = true;
		await pick(LEAVE);
		await vi.waitFor(() => expect(held).toHaveLength(1));
		await pick(COUNT);
		held[0]();
		await vi.waitFor(() => expect(held).toHaveLength(2));
		held[1]();
		await vi.waitFor(() => expect(said()).toBe(failed));
		await more(reader());
		await expect.element(item(LEAVE)).toBeVisible();
		await expect.element(fact()).not.toBeInTheDocument();
	});

	it('keep the second of two quick choices when the first is refused', async () => {
		await reading(1000);
		mocks.get.mockResolvedValue(answer(undefined, 503));
		held = [];
		await pick(LEAVE);
		await vi.waitFor(() => expect(held).toHaveLength(1));
		await pick(COUNT);
		await pick(LEAVE);
		refused = true;
		held[0]();
		await vi.waitFor(() => expect(held).toHaveLength(2));
		await expect.element(fact()).toBeVisible();
		refused = false;
		held[1]();
		await vi.waitFor(() => expect(held).toHaveLength(3));
		held[2]();
		await vi.waitFor(() => expect(mails[0].left_out).toBe(true));
		await expect.element(fact()).toBeVisible();
		expect(sent.map((one) => (one as [string, { left_out: boolean }])[1].left_out)).toEqual([
			true,
			false,
			true
		]);
	});

	it('answered once the inbox was left, open and close nothing', async () => {
		const screen = await reading(1000);
		held = [];
		await pick(LEAVE);
		await vi.waitFor(() => expect(held).toHaveLength(1));
		await screen.unmount();
		mocks.goto.mockClear();
		held[0]();
		held = null;
		messages.undo();
		await vi.waitFor(() => expect(sent).toHaveLength(2));
		await vi.waitFor(() => expect(mails[0].left_out).toBe(false));
		expect(mocks.goto).not.toHaveBeenCalled();
		expect(back).not.toHaveBeenCalled();
	});

	it('are a filter of the panel', async () => {
		change([999], { left_out: true });
		app.arrive('');
		const screen = await render(Page);
		await expect.element(row(0)).toBeVisible();
		await screen.getByRole('button', { name: 'Filters' }).click();
		const select = screen.getByRole('dialog').getByRole('combobox', { name: 'Statistics' });
		await expect.element(select).toHaveValue('all');
		await userEvent.selectOptions(select, 'left-out');
		expect(mocks.goto.mock.lastCall?.[0]).toBe('/inbox?statistics=left-out');
		await vi.waitFor(() => expect(ids()).toEqual([999]));
		await userEvent.selectOptions(select, 'counted');
		await vi.waitFor(() => expect(ids()).toContain(1000));
		expect(ids()).not.toContain(999);
		await userEvent.selectOptions(select, 'all');
		expect(mocks.goto.mock.lastCall?.[0]).toBe('/inbox');
	});

	it.each([
		['counted', 'Counted in statistics', 1000],
		['left-out', 'Left out of statistics', 999]
	])('narrow the list from the address: %s', async (statistics, name, first) => {
		app.arrive(`?statistics=${statistics}`);
		change([999], { left_out: true });
		const screen = await render(Page);
		await vi.waitFor(() => expect(ids()[0]).toBe(first));
		expect(ids().includes(999)).toBe(first === 999);
		await screen.getByRole('button', { name: `Remove the filter ${name}` }).click();
		expect(mocks.goto.mock.lastCall?.[0]).toBe('/inbox');
	});
});

describe('to reply and waiting', () => {
	const follow = (id: number, state: 'to_reply' | 'waiting') => {
		inventedStates.set(id, { [state]: true });
		change([id], { [state]: true });
	};
	const settled = (ids: number[], settled: boolean) => ['settle', { ids, settled }];

	it('are settled by the button of the open mail, and Undo names the earlier mails', async () => {
		follow(1000, 'to_reply');
		await reading(1000);
		await expect.element(row(0)).toMatchTextContent(/To reply/);
		await reader().getByRole('button', { name: 'Handled' }).click();
		expect(said()).toBe('Mail marked as handled.');
		await expect.element(row(0)).not.toMatchTextContent(/To reply/);
		await expect
			.element(reader().getByText('This mail waits for your reply.'))
			.not.toBeInTheDocument();
		await vi.waitFor(() => expect(mails[0].to_reply).toBe(false));
		messages.undo();
		await expect.element(reader().getByText('This mail waits for your reply.')).toBeVisible();
		await vi.waitFor(() => expect(said()).toBe('Action undone.'));
		expect(sent).toEqual([
			settled([1000], true),
			settled([1000], false),
			settled([EARLIER], false)
		]);
	});

	it('are settled by the key, from the list and from the open mail, and z takes it back', async () => {
		follow(1000, 'waiting');
		app.arrive('');
		await render(Page);
		await expect.element(row(0)).toMatchTextContent(/Waiting for a reply/);
		(row(0).element() as HTMLElement).focus();
		await press('d');
		expect(said()).toBe('No longer waiting for a reply.');
		await vi.waitFor(() => expect(mails[0].waiting).toBe(false));
		await press('z');
		await expect.element(row(0)).toMatchTextContent(/Waiting for a reply/);
		await vi.waitFor(() => expect(mails[0].waiting).toBe(true));
		await press('{Enter}');
		await expect.element(reader().getByText('No reply yet.')).toBeVisible();
		await press('d');
		await expect.element(reader().getByText('No reply yet.')).not.toBeInTheDocument();
	});

	it('are settled together in a selection, with one message and one Undo', async () => {
		follow(1000, 'to_reply');
		follow(999, 'waiting');
		app.arrive('');
		const screen = await render(Page);
		await expect.element(row(2)).toBeVisible();
		await screen.getByRole('button', { name: 'Select' }).click();
		for (const at of [0, 1, 2]) await row(at).click();
		await more(screen.getByRole('toolbar'));
		await item('Handled').click();
		await vi.waitFor(() => expect(said()).toBe('2 mails marked as handled.'));
		await vi.waitFor(() => expect(mails[1].waiting).toBe(false));
		messages.undo();
		await vi.waitFor(() => expect(mails[0].to_reply && mails[1].waiting).toBe(true));
		await vi.waitFor(() => expect(sent).toHaveLength(5));
		expect(sent).toEqual(
			expect.arrayContaining([
				settled([1000], true),
				settled([999], true),
				settled([EARLIER], false)
			])
		);
	});

	it('are not offered for other mails, and the key asks nothing', async () => {
		await reading(1000);
		await more(reader());
		await expect.element(item('Mute the conversation')).toBeVisible();
		expect(item('Handled').elements()).toHaveLength(0);
		await press('{Escape}');
		(row(0).element() as HTMLElement).focus();
		await press('d');
		expect(sent).toEqual([]);
	});

	it('are as they were when the server refuses, without Undo', async () => {
		follow(1000, 'to_reply');
		await reading(1000);
		refused = true;
		await reader().getByRole('button', { name: 'Handled' }).click();
		await vi.waitFor(() => expect(said()).toBe('The follow-up could not be changed for 1 mail.'));
		expect(messages.current?.undo).toBeUndefined();
		await expect.element(reader().getByText('This mail waits for your reply.')).toBeVisible();
	});

	it('undone after a lost answer, are taken back all the same', async () => {
		follow(1000, 'to_reply');
		await reading(1000);
		broken = 'applied';
		held = [];
		await reader().getByRole('button', { name: 'Handled' }).click();
		await vi.waitFor(() => expect(held).toHaveLength(1));
		messages.undo();
		broken = null;
		held[0]();
		held = null;
		await vi.waitFor(() => expect(sent).toEqual([settled([1000], true), settled([1000], false)]));
		await vi.waitFor(() => expect(mails[0].to_reply).toBe(true));
	});

	it('keep the selection when the key finds none in it, and ignore a key held down', async () => {
		follow(998, 'to_reply');
		app.arrive('');
		const screen = await render(Page);
		await expect.element(row(2)).toBeVisible();
		rows()[2].focus();
		const heldDown = () =>
			new KeyboardEvent('keydown', { key: 'd', repeat: true, bubbles: true, cancelable: true });
		rows()[2].dispatchEvent(heldDown());
		await screen.getByRole('button', { name: 'Select' }).click();
		for (const at of [0, 1]) await row(at).click();
		rows()[0].focus();
		await press('d');
		await expect.element(screen.getByRole('toolbar')).toBeVisible();
		expect(sent).toEqual([]);
	});

	it('are settled by the key in an open mail that the list does not show', async () => {
		follow(996, 'to_reply');
		await reading(996, '?is=unread');
		const button = reader().getByRole('button', { name: 'Handled' });
		(button.element() as HTMLElement).focus();
		button
			.element()
			.dispatchEvent(
				new KeyboardEvent('keydown', { key: 'd', repeat: true, bubbles: true, cancelable: true })
			);
		expect(sent).toEqual([]);
		await press('d');
		await vi.waitFor(() => expect(sent).toEqual([settled([996], true)]));
	});

	it('are filters of the panel, one at a time', async () => {
		app.arrive('');
		const screen = await render(Page);
		await expect.element(row(0)).toBeVisible();
		await screen.getByRole('button', { name: 'Filters' }).click();
		const panel = screen.getByRole('dialog');
		await panel.getByRole('checkbox', { name: 'To reply' }).click();
		expect(mocks.goto.mock.lastCall?.[0]).toBe('/inbox?is=to_reply');
		await panel.getByRole('checkbox', { name: 'Waiting for a reply' }).click();
		expect(mocks.goto.mock.lastCall?.[0]).toBe('/inbox?in=everywhere&is=waiting');
		await expect.element(panel.getByRole('checkbox', { name: 'To reply' })).not.toBeChecked();
	});
});

it('shows in the row of the open mail what was changed elsewhere, once it left the list', async () => {
	await reading(1000, '?is=unread');
	change([1000], { is_read: true, locked: false, tag: 'work' });
	announce();
	await expect.element(filed()).toHaveAccessibleName('Work: change the tag');
	await vi.waitFor(() => expect(row(0).element().textContent).toMatch(/Work/), 3000);
	expect(ids()[0]).toBe(1000);
	expect(row(0).element().textContent).not.toMatch(/Unread|Locked/);
});

it('believes the latest facts, not the last to answer, for the row of the open mail', async () => {
	await reading(1000, '?is=unread');
	change([1000], { is_read: true });
	announce();
	await vi.waitFor(() => expect(row(0).element().textContent).not.toMatch(/Unread/), 3000);
	const read = mocks.get.getMockImplementation()!;
	const late: (() => void)[] = [];
	mocks.get.mockImplementation((path: string, asked: Asked) => {
		const given = read(path, asked) as unknown;
		if (path !== '/api/v1/mails/{id}') return given;
		return new Promise((done) => late.push(() => done(given)));
	});
	change([1000], { tag: 'work' });
	announce();
	change([1000], { tag: 'personal' });
	announce();
	await vi.waitFor(() => expect(late).toHaveLength(2));
	late[1]();
	await expect.element(filed()).toHaveAccessibleName('Personal: change the tag');
	late[0]();
	await new Promise((done) => setTimeout(done, 50));
	await expect.element(row(0)).toMatchTextContent(/Personal/);
});

describe('the history of the open mail', () => {
	const dialog = browser.getByRole('dialog', { name: 'History of this mail' });
	const queries = () =>
		(mocks.get.mock.calls as [string, Asked | undefined][])
			.filter(([path]) => path === '/api/v1/audit')
			.map(([, options]) => options!.params!.query);

	it('opens from the menu, then gives the focus back to it', async () => {
		const get = mocks.get.getMockImplementation()!;
		mocks.get.mockImplementation((path: string, options?: Asked) =>
			path === '/api/v1/tags'
				? Promise.resolve(answer([...tags, { ...tags[0], key: 'rent', name: 'Invented name' }]))
				: (get(path, options) as unknown)
		);
		logged = [
			{
				id: 1,
				at: '2026-01-05T09:00:00Z',
				actor: { kind: 'claude', id: null, label: null, detail: null },
				resource: { kind: 'mail', id: '999', label: 'Invented' },
				account_id: 1,
				action: 'classified',
				changes: { category: [null, 'rent'] },
				details: null
			}
		];
		await reading(999);
		await more(reader());
		await item('See the history').click();
		await expect.element(dialog).toBeVisible();
		expect(queries()).toEqual([{ resource: 'mail', resource_id: '999', limit: 50 }]);
		await expect
			.element(dialog.getByRole('button', { name: /Claude sorted this mail/ }))
			.toMatchTextContent('Invented name');
		await dialog.getByRole('button', { name: 'Close' }).click();
		await expect.element(dialog).not.toBeInTheDocument();
		await expect.element(reader().getByRole('button', { name: 'More actions' })).toHaveFocus();
	});

	it('leaves the keys of the list alone while it is open', async () => {
		await reading(999);
		await more(reader());
		await item('See the history').click();
		await expect.element(dialog.getByRole('button', { name: 'Close' })).toHaveFocus();
		await press('j');
		await press('e');
		await new Promise((done) => setTimeout(done, 50));
		expect(app.page.url.searchParams.get('mail')).toBe('999');
		expect(mocks.post).not.toHaveBeenCalledWith('/api/v1/mails/move', expect.anything());
	});

	it('is there for a mail gone from its mailbox', async () => {
		detail = { gone_since: '2026-01-05T09:00:00Z' };
		change([999], { gone: true });
		app.arrive('?mail=999');
		await render(Page);
		await more(reader());
		await expect.element(item('See the history')).not.toHaveAttribute('aria-disabled', 'true');
	});

	it('closes with its mail', async () => {
		await reading(999);
		await more(reader());
		await item('See the history').click();
		await expect.element(dialog).toBeVisible();
		await app.navigate('/inbox?mail=1000');
		await expect.element(dialog).not.toBeInTheDocument();
		expect(queries()).toHaveLength(1);
	});

	it('is not offered for a selection', async () => {
		const screen = await reading(999);
		await screen.getByRole('button', { name: 'Select' }).click();
		await row(0).click();
		await more(screen.getByRole('toolbar'));
		await expect.element(item('Move to inbox')).toBeInTheDocument();
		expect(item('See the history').elements()).toHaveLength(0);
	});
});

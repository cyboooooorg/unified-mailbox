import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { page as browser, userEvent } from 'vitest/browser';
import { render } from 'vitest-browser-svelte';
import type { components } from '../api/schema';
import { locale } from '../i18n/locale.svelte';
import { GROUP_MS } from '../status/grouped';
import '../ui/tokens.css';
import type { AuditQuery } from './address';
import HistoryDialog from './HistoryDialog.svelte';

type Entry = components['schemas']['AuditEntryDto'];
type Listener = { onConnect(): void; onEvent(event: unknown): void };

const mocks = vi.hoisted(() => ({ get: vi.fn(), listeners: new Set<Listener>() }));
vi.mock('../api/app', () => ({ api: { GET: mocks.get } }));
vi.mock('../events/hub.svelte', () => ({
	events: {
		subscribe(listener: Listener) {
			mocks.listeners.add(listener);
			return () => mocks.listeners.delete(listener);
		}
	}
}));

const tags = [{ key: 'work', name: 'Job', color: '#2f9e44' }] as components['schemas']['TagDto'][];

const entry = (id: number, over: Partial<Entry> = {}): Entry => ({
	id,
	at: new Date().toISOString(),
	actor: { kind: 'device', id: '1', label: `Laptop ${id}`, detail: null },
	resource: { kind: 'mail', id: '42', label: 'Invented subject' },
	account_id: 1,
	action: 'moved',
	changes: { location: ['inbox', 'archive'] },
	details: null,
	...over
});

/** What the log has about the mail, newest first, and how many entries a page holds. */
let log: Entry[];
let size: number;
let failing: boolean;
const asked: AuditQuery[] = [];

beforeEach(async () => {
	log = [entry(3), entry(2), entry(1)];
	size = 50;
	failing = false;
	asked.length = 0;
	mocks.listeners.clear();
	mocks.get
		.mockReset()
		.mockImplementation((_: string, { params: { query } }: { params: { query: AuditQuery } }) => {
			asked.push(query);
			if (failing) return Promise.resolve({ data: undefined });
			const rest = log.filter(({ id }) => id < (query.before ?? Infinity));
			const items = rest.slice(0, size);
			const next_before = rest.length > size ? items.at(-1)!.id : null;
			return Promise.resolve({ data: { items, next_before } });
		});
	locale.set('en');
	await browser.viewport(1100, 800);
});
afterEach(() => locale.set('en'));

const open = () => render(HistoryDialog, { open: true, id: 42, tags });
const dialog = browser.getByRole('dialog', { name: 'History of this mail' });
const row = (id: number) => dialog.getByRole('button', { name: new RegExp(`Laptop ${id}\\b`) });
const button = (name: string) => dialog.getByRole('button', { name, exact: true });
const status = dialog.getByRole('status');
const plain = (element: Element) => element.textContent.replace(/[\u2068\u2069]/g, '');

describe('the history of one mail', () => {
	it('asks for the entries of the mail, once it is open', async () => {
		const screen = await render(HistoryDialog, { open: false, id: 42, tags });
		expect(asked).toEqual([]);
		expect(mocks.listeners.size).toBe(0);
		await screen.rerender({ open: true });
		await expect.element(row(3)).toBeVisible();
		expect(mocks.get.mock.calls[0][0]).toBe('/api/v1/audit');
		expect(asked).toEqual([{ resource: 'mail', resource_id: '42', limit: 50 }]);
		await expect.element(dialog.getByRole('heading', { name: 'Today', level: 3 })).toBeVisible();
		await expect.element(status).toHaveTextContent('3 entries shown');
	});

	it('does not name the mail, and leads nowhere', async () => {
		log = [
			entry(1, {
				action: 'classified',
				actor: { kind: 'claude', id: null, label: null, detail: { model: 'a-model' } },
				changes: { category: [null, 'work'] }
			})
		];
		await open();
		const claude = dialog.getByRole('button', { name: /Claude/ });
		await expect.element(claude).toBeVisible();
		expect(plain(claude.element())).toContain('Claude sorted this mail as Job');
		await claude.click();
		await expect.element(dialog.getByText('a-model')).toBeVisible();
		expect(dialog.getByRole('link').elements()).toHaveLength(0);
		expect(dialog.element().textContent).not.toContain('Invented subject');
	});

	it('brings the older entries, and gives the focus to the first', async () => {
		size = 2;
		await open();
		await expect.element(row(2)).toBeVisible();
		await expect.element(row(1)).not.toBeInTheDocument();
		(button('Show more').element() as HTMLElement).focus();
		await userEvent.keyboard('{Enter}');
		await expect.element(row(1)).toHaveFocus();
		// The dialog, which lost its button, does not take it back.
		await new Promise((done) => setTimeout(done, 100));
		await expect.element(row(1)).toHaveFocus();
		expect(asked.at(-1)).toEqual({ resource: 'mail', resource_id: '42', limit: 50, before: 2 });
	});

	it('keeps the focus on its button while older entries remain', async () => {
		size = 1;
		await open();
		await expect.element(row(3)).toBeVisible();
		(button('Show more').element() as HTMLElement).focus();
		await userEvent.keyboard('{Enter}');
		await expect.element(row(2)).toBeVisible();
		await new Promise((done) => setTimeout(done, 100));
		await expect.element(button('Show more')).toHaveFocus();
	});

	it.each([
		['en', 'The log has nothing about this mail: it only keeps recent actions.'],
		['fr', "Le journal n'a rien sur ce mail : il ne garde que les actions récentes."]
	] as const)('says that there is nothing, in %s', async (language, said) => {
		log = [];
		locale.set(language);
		await render(HistoryDialog, { open: true, id: 42, tags });
		await expect.element(browser.getByRole('status')).toHaveTextContent(said);
	});

	it('offers to try again when it cannot be read', async () => {
		failing = true;
		await open();
		await expect
			.element(dialog.getByRole('alert'))
			.toMatchTextContent('The history could not be loaded.');
		await expect.element(status).toHaveTextContent('');
		failing = false;
		await button('Try again').click();
		await expect.element(row(3)).toBeVisible();
		await expect.element(dialog.getByRole('alert')).not.toBeInTheDocument();
	});

	it.each(['an event', 'a connection'])('shows what is new after %s', async (what) => {
		await open();
		await expect.element(row(3)).toBeVisible();
		log = [entry(4), ...log];
		for (const listener of mocks.listeners) {
			if (what === 'an event') listener.onEvent({ type: 'mails_changed' });
			else listener.onConnect();
		}
		await expect.element(row(4)).toBeVisible();
	});

	it('stops listening once closed, and reads again when it opens again', async () => {
		const screen = await open();
		await expect.element(row(3)).toBeVisible();
		for (const listener of mocks.listeners) listener.onEvent({ type: 'mails_changed' });
		await button('Close').click();
		await expect.element(dialog).not.toBeInTheDocument();
		expect(mocks.listeners.size).toBe(0);
		await new Promise((done) => setTimeout(done, GROUP_MS + 200));
		expect(asked).toHaveLength(1);
		await screen.rerender({ open: true });
		await expect.element(row(3)).toBeVisible();
		expect(asked).toHaveLength(2);
	});

	it.each([
		[360, 560],
		[560, 320],
		[740, 320]
	])('keeps its button in sight under a long list, at %s x %s', async (width, height) => {
		await browser.viewport(width, height);
		log = Array.from({ length: 40 }, (_, at) => entry(40 - at));
		await open();
		await expect.element(row(40)).toBeVisible();
		const { bottom } = button('Close').element().getBoundingClientRect();
		expect(bottom).toBeLessThanOrEqual(height);
		expect(row(40).element().getBoundingClientRect().top).toBeGreaterThan(0);
		const box = dialog.element();
		expect(box.scrollHeight).toBe(box.clientHeight);
	});
});

import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { page as browser, userEvent } from 'vitest/browser';
import { render } from 'vitest-browser-svelte';
import type { components } from '../../../lib/api/schema';
import type { AuditQuery } from '../../../lib/audit/address';
import { locale } from '../../../lib/i18n/locale.svelte';
import * as app from '../../../lib/reader/fixtures-app.svelte';
import { GROUP_MS } from '../../../lib/status/grouped';
import '../../../lib/ui/tokens.css';
import Page from './+page.svelte';

type Entry = components['schemas']['AuditEntryDto'];
type Listener = { onConnect(): void; onEvent(event: unknown): void };

const mocks = vi.hoisted(() => ({
	goto: vi.fn(),
	get: vi.fn(),
	listeners: new Set<Listener>()
}));
vi.mock('$app/navigation', () => ({ goto: mocks.goto }));
vi.mock('$app/state', () => import('../../../lib/reader/fixtures-app.svelte'));
vi.mock('../../../lib/api/app', () => ({ api: { GET: mocks.get } }));
vi.mock('../../../lib/events/hub.svelte', () => ({
	events: {
		subscribe(listener: Listener) {
			mocks.listeners.add(listener);
			return () => mocks.listeners.delete(listener);
		}
	}
}));

const entry = (id: number, name: string, over: Partial<Entry> = {}): Entry => ({
	id,
	at: new Date().toISOString(),
	actor: { kind: 'device', id: '1', label: 'Laptop', detail: null },
	resource: { kind: 'tag', id: 'work', label: name },
	account_id: null,
	action: 'updated',
	changes: { color: ['#1971c2', '#2f9e44'] },
	details: null,
	...over
});

const accounts = {
	accounts: [
		{ id: 1, email: 'ann@example.com' },
		{ id: 2, email: 'bob@example.com' }
	],
	connectable: []
};
const tags = [{ key: 'work', name: 'Work', color: '#2f9e44', description: null }];

/** The whole log, newest first, and how many entries a page holds. */
let log: Entry[];
let size: number;
let failing: boolean;

/** The queries of the log, in order. */
const asked: AuditQuery[] = [];
const last = () => asked.at(-1);

const pageOf = ({ before }: AuditQuery) => {
	const rest = log.filter((one) => before === undefined || one.id < before);
	const items = rest.slice(0, size);
	return { items, next_before: rest.length > size ? items.at(-1)!.id : null };
};

type Options = { params: { query: AuditQuery } };
function answer(path: string, options?: Options) {
	if (path === '/api/v1/tags') return Promise.resolve({ data: tags });
	if (path === '/api/v1/accounts') return Promise.resolve({ data: accounts });
	asked.push(options!.params.query);
	return Promise.resolve({ data: failing ? undefined : pageOf(options!.params.query) });
}

const emit = (type = 'mails_changed') => {
	for (const listener of mocks.listeners) listener.onEvent({ type });
};
const wait = (ms: number) => new Promise((done) => setTimeout(done, ms));

beforeEach(async () => {
	log = [entry(3, 'Third'), entry(2, 'Second'), entry(1, 'First')];
	size = 50;
	failing = false;
	asked.length = 0;
	mocks.listeners.clear();
	mocks.get.mockReset().mockImplementation(answer);
	mocks.goto.mockReset().mockImplementation(app.navigate);
	app.arrive('');
	await app.navigate('/settings/audit', { replace: true });
	locale.set('en');
	await browser.viewport(1100, 800);
});
afterEach(() => vi.useRealTimers());

async function open(search = '') {
	if (search) await app.navigate(`/settings/audit${search}`, { replace: true });
	const screen = await render(Page);
	return {
		screen,
		status: screen.getByRole('status'),
		row: (name: string) => screen.getByRole('button', { name: new RegExp(name) }),
		button: (name: string) => screen.getByRole('button', { name, exact: true }),
		radio: (name: string) => screen.getByRole('radio', { name, exact: true }),
		field: screen.getByRole('searchbox', { name: 'Search the audit log' })
	};
}

const address = () => app.page.url.pathname + app.page.url.search;

describe('the audit log', () => {
	it('opens on what the user did', async () => {
		const { row, radio, screen } = await open();
		await expect.element(row('Third')).toBeVisible();
		await expect.element(radio('You')).toBeChecked();
		await expect.element(screen.getByRole('heading', { name: 'Today' })).toBeVisible();
		await expect.element(screen.getByRole('link', { name: 'Settings' })).toBeVisible();
		expect(asked).toEqual([{ limit: 50, actor: 'device' }]);
		expect(mocks.goto).not.toHaveBeenCalled();
	});

	it.each([
		['Claude', 'claude', 'claude'],
		['Mailboxes', 'mailbox', 'mailboxes'],
		['Server', 'system', 'server'],
		['Everything', undefined, 'all']
	])('asks for %s, and says so in the address', async (name, actor, who) => {
		const { radio } = await open();
		await radio(name).click();
		await expect.poll(address).toBe(`/settings/audit?who=${who}`);
		await expect.poll(last).toEqual(actor ? { limit: 50, actor } : { limit: 50 });
		expect(mocks.goto).toHaveBeenLastCalledWith(`/settings/audit?who=${who}`, {
			reset: false,
			replace: true
		});
	});

	it('searches once the typing stops, or on Enter', async () => {
		const { field } = await open();
		await expect.element(field).toHaveAttribute('maxlength', '200');
		await field.fill('Work ');
		await expect.poll(() => last()?.q).toBe('Work');
		expect(address()).toBe('/settings/audit?q=Work');
		// The space typed stays.
		await expect.element(field).toHaveValue('Work ');
		await field.fill('Job');
		await userEvent.keyboard('{Enter}');
		expect(mocks.goto).toHaveBeenLastCalledWith('/settings/audit?q=Job', {
			reset: false,
			replace: true
		});
	});

	it('shows the search of the address, and follows it', async () => {
		const { field } = await open('?q=Work');
		await expect.element(field).toHaveValue('Work');
		await app.navigate('/settings/audit?q=Job', { replace: true });
		await expect.element(field).toHaveValue('Job');
	});

	it('filters by what was changed, account and days', async () => {
		const { button, screen } = await open();
		await button('Filters').click();
		await userEvent.selectOptions(screen.getByLabelText('What was changed'), 'tag');
		await expect.poll(() => last()?.resource).toBe('tag');
		await userEvent.selectOptions(screen.getByLabelText('Account', { exact: true }), '2');
		await expect.poll(() => last()?.account_id).toBe(2);
		await screen.getByLabelText('From', { exact: true }).fill('2026-03-01');
		await expect.poll(() => last()?.since).toBe(new Date(2026, 2, 1).toISOString());
		await screen.getByLabelText('To', { exact: true }).fill('2026-03-02');
		await expect
			.poll(() => last()?.until)
			.toBe(new Date(new Date(2026, 2, 3).getTime() - 1).toISOString());
		expect(address()).toBe('/settings/audit?resource=tag&account=2&from=2026-03-01&to=2026-03-02');
		await expect.element(button('Filters (4)')).toBeInTheDocument();
	});

	it('reads the next page, and offers again after a failure', async () => {
		size = 2;
		const { row, button, screen } = await open();
		await expect.element(row('Second')).toBeVisible();
		failing = true;
		await button('Show more').click();
		await expect.element(screen.getByRole('alert')).toBeVisible();
		await expect.element(row('Second')).toBeVisible();
		failing = false;
		await button('Try again').click();
		await expect.element(row('First')).toBeVisible();
		expect(last()).toEqual({ limit: 50, actor: 'device', before: 2 });
		await expect.element(button('Show more')).not.toBeInTheDocument();
	});

	it('offers to try again when the log cannot be read', async () => {
		failing = true;
		const { row, button, screen } = await open();
		await expect.element(screen.getByRole('alert')).toBeVisible();
		failing = false;
		await button('Try again').click();
		await expect.element(row('Third')).toBeVisible();
	});

	it.each(['an event', 'a connection', 'a return to the page'])(
		'puts the new entries on top after %s, and keeps the rows unfolded',
		async (what) => {
			const { row, screen } = await open();
			await row('Second').click();
			log = [entry(4, 'Fourth'), ...log];
			if (what === 'an event') emit();
			else if (what === 'a connection') mocks.listeners.forEach((one) => one.onConnect());
			else document.dispatchEvent(new Event('visibilitychange'));
			await expect.element(row('Fourth')).toBeVisible();
			await expect.element(screen.getByRole('listitem').first()).toMatchTextContent('Fourth');
			await expect.element(row('Second')).toHaveAttribute('aria-expanded', 'true');
		}
	);

	it('reads again once for the events that come together', async () => {
		const { row } = await open();
		await expect.element(row('Third')).toBeVisible();
		emit();
		emit('tags_changed');
		emit('job');
		await wait(GROUP_MS + 200);
		expect(asked).toHaveLength(2);
	});

	it('drops the late answer of a former filter', async () => {
		let late!: () => void;
		mocks.get.mockImplementation((path: string, options?: Options) => {
			if (path !== '/api/v1/audit' || options!.params.query.actor !== 'device') {
				return answer(path, options);
			}
			return new Promise((done) => {
				late = () => done({ data: { items: [entry(9, 'Late')], next_before: null } });
			});
		});
		const { radio, row, screen } = await open();
		await radio('Claude').click();
		await expect.element(row('Third')).toBeVisible();
		late();
		await wait(50);
		await expect.element(screen.getByRole('button', { name: /Late/ })).not.toBeInTheDocument();
	});

	it('unfolds and folds a row with the keyboard', async () => {
		const { row, screen } = await open();
		await expect.element(row('Third')).toHaveAttribute('aria-expanded', 'false');
		(row('Third').element() as HTMLElement).focus();
		await userEvent.keyboard('{Enter}');
		await expect.element(row('Third')).toHaveAttribute('aria-expanded', 'true');
		await expect.element(screen.getByText('Blue', { exact: true })).toBeVisible();
		await expect.element(screen.getByRole('link', { name: 'See the tag' })).toBeVisible();
		await userEvent.keyboard(' ');
		await expect.element(row('Third')).toHaveAttribute('aria-expanded', 'false');
	});

	it('has no button on a row with nothing to unfold', async () => {
		log = [entry(1, 'Gone', { action: 'deleted', changes: null })];
		const { screen } = await open();
		await expect.element(screen.getByText(/deleted the tag/)).toBeVisible();
		await expect.element(screen.getByRole('button', { name: /Gone/ })).not.toBeInTheDocument();
	});

	it('says that there is nothing yet', async () => {
		log = [];
		const { status, button } = await open('?who=claude');
		await expect.element(status).toHaveTextContent('Nothing yet.');
		await expect.element(button('Clear the search and filters')).not.toBeInTheDocument();
	});

	it('says that nothing matches, and clears all but who', async () => {
		log = [];
		const { status, button, field } = await open('?who=claude&q=zzz&resource=tag');
		await expect.element(status).toHaveTextContent('Nothing matches.');
		await button('Clear the search and filters').click();
		await expect.poll(address).toBe('/settings/audit?who=claude');
		await expect.element(field).toHaveValue('');
		await expect.element(status).toHaveTextContent('Nothing yet.');
	});

	it('moves the headings on after midnight', async () => {
		vi.useFakeTimers({ now: new Date(2026, 0, 5, 23, 59, 30), shouldAdvanceTime: true });
		log = [entry(1, 'Late')];
		const { screen } = await open();
		await expect.element(screen.getByRole('heading', { name: 'Today' })).toBeVisible();
		await vi.advanceTimersByTimeAsync(60_000);
		await expect.element(screen.getByRole('heading', { name: 'Yesterday' })).toBeVisible();
	});
});

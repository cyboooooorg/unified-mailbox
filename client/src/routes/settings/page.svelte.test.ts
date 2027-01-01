import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { render } from 'vitest-browser-svelte';
import type { components } from '../../lib/api/schema';
import { events } from '../../lib/events/hub.svelte';
import type { EventStreamOptions, StreamState } from '../../lib/events/stream';
import { locale } from '../../lib/i18n/locale.svelte';
import { mode } from '../../lib/mode/mode.svelte';
import { messages } from '../../lib/ui';
import '../../lib/ui/tokens.css';
import { runThemeScript } from '../../lib/theme/script';
import Page from './+page.svelte';

type Schemas = components['schemas'];

const mocks = vi.hoisted(() => ({
	connectEvents: vi.fn(),
	get: vi.fn(),
	put: vi.fn(),
	post: vi.fn(),
	del: vi.fn()
}));
vi.mock('$app/navigation', () => ({ goto: vi.fn() }));
vi.mock('../../lib/api/app', () => ({
	api: { GET: mocks.get, PUT: mocks.put, POST: mocks.post, DELETE: mocks.del }
}));
vi.mock('../../lib/events/stream', () => ({ connectEvents: mocks.connectEvents }));

const health: Schemas['HealthDto'] = { status: 'ok', version: '1.2.3' };
const devices: Schemas['DeviceDto'][] = [
	{ id: 1, name: 'Phone', created_at: '2026-01-05T09:00:00Z', last_seen_at: null, current: false },
	{ id: 2, name: 'Tablet', created_at: '2026-01-05T09:00:00Z', last_seen_at: null, current: true }
];

const account = {
	id: 3,
	provider: 'gmail',
	email: 'ann@example.com',
	status: 'connected',
	last_error: null,
	last_sync_at: null,
	history_enabled: false,
	history: {
		running: false,
		job_id: null,
		indexed: 0,
		last_run_at: null,
		done_at: null,
		next_run_at: null,
		error: null
	}
};
const removal: Schemas['JobDto'] = {
	id: 12,
	kind: 'account_removal',
	status: 'running',
	done: 0,
	failed: 0,
	total: null,
	error: null,
	created_at: '2026-01-05T09:00:00Z',
	finished_at: null
};

const tag: Schemas['TagDto'] = {
	key: 'invented',
	name: 'Voyages',
	description: 'Tickets.',
	color: '#2f9e44',
	is_default: false,
	deletable: true,
	mail_count: 2
};

let closeStream: () => void;

/** Invented answers; a path that is missing cannot be reached. */
let answers: Record<string, unknown>;

beforeEach(async () => {
	answers = {
		'/api/v1/health': health,
		'/api/v1/devices': devices,
		'/api/v1/accounts': { accounts: [account], connectable: ['imap'] },
		'/api/v1/sync': { paused: false, running: false, next_sync_at: null, waiting: 0 },
		'/api/v1/tags': [tag],
		'/api/v1/jobs': [],
		'/api/v1/settings/language': { language: 'en' },
		'/api/v1/settings/mode': { mode: 'dry_run' }
	};
	mocks.connectEvents.mockReset().mockResolvedValue(undefined);
	mocks.get.mockReset().mockImplementation((path: string) =>
		path in answers
			? Promise.resolve({
					data: answers[path],
					response: { status: answers[path] === undefined ? 404 : 200 }
				})
			: Promise.reject(new TypeError('Failed to fetch'))
	);
	localStorage.clear();
	await runThemeScript();
	locale.set('en');
	// As the layout does.
	closeStream = events.start({ tokens: {} as never, onUnauthorized: () => {} });
});
afterEach(() => closeStream());

/** Opens the page and connects its stream, which loads every part. */
async function connected() {
	const screen = await render(Page);
	const [options] = mocks.connectEvents.mock.calls[0] as [EventStreamOptions];
	options.onConnect();
	return screen;
}

it('shows that it is connecting before the stream says anything', async () => {
	const screen = await render(Page);
	await expect.element(screen.getByText('Connecting…')).toBeVisible();
});

it('loads its parts at once when the stream is already open', async () => {
	const [options] = mocks.connectEvents.mock.calls[0] as [EventStreamOptions];
	options.onState?.('connected');
	const screen = await render(Page);
	await expect.element(screen.getByText('Tablet')).toBeVisible();
	await screen.unmount();
	mocks.get.mockClear();
	options.onConnect();
	expect(mocks.get).not.toHaveBeenCalled();
});

it.each<[StreamState, string]>([
	['connecting', 'Connecting…'],
	['connected', 'Connected'],
	['reconnecting', 'Reconnecting…'],
	['stopped', 'Disconnected']
])('labels the stream state "%s"', async (state, label) => {
	const screen = await render(Page);
	const [options] = mocks.connectEvents.mock.calls[0] as [EventStreamOptions];
	// Leaves the initial state first, so that "connecting" is tested too.
	options.onState?.(state === 'stopped' ? 'connected' : 'stopped');
	options.onState?.(state);
	await expect.element(screen.getByText(label)).toBeVisible();
});

it('marks the device that is used, and only that one', async () => {
	const screen = await connected();
	const devices = screen.getByRole('region', { name: 'Devices' });
	const device = (name: string) => devices.getByRole('listitem').filter({ hasText: name });
	await expect.element(device('Tablet')).toMatchTextContent(/This device/);
	await expect.element(device('Phone')).not.toMatchTextContent(/This device/);
});

it.each([204, 404])('loads the shorter list after a revocation answered %i', async (status) => {
	const screen = await connected();
	const section = screen.getByRole('region', { name: 'Devices' });
	const phone = section.getByRole('listitem').filter({ hasText: 'Phone' });
	await expect.element(phone).toBeVisible();
	// No event follows: the page asks by itself.
	mocks.del.mockImplementation(() => {
		answers['/api/v1/devices'] = devices.filter((device) => device.name !== 'Phone');
		const error = status === 404 ? { error: { code: 'not_found' } } : undefined;
		return Promise.resolve({ error, response: new Response(null, { status }) });
	});
	await section.getByRole('button', { name: 'Revoke \u2068Phone\u2069', exact: true }).click();
	await screen.getByRole('dialog').getByRole('button', { name: 'Revoke', exact: true }).click();
	await expect.element(phone).not.toBeInTheDocument();
	await expect.element(section.getByText('Tablet')).toBeVisible();
});

it('has its sections', async () => {
	const screen = await render(Page);
	const part = (name: string) => screen.getByRole('region', { name });
	for (const name of ['Mode', 'Colours', 'Density']) {
		await expect.element(part('Appearance').getByRole('group', { name })).toBeVisible();
	}
	await expect
		.element(part('Language').getByLabelText('Language of the interface'))
		.toHaveValue('en');
	await expect.element(part('Accounts')).toBeVisible();
	await expect.element(part('Tags')).toBeVisible();
	await expect.element(part('Devices')).toBeVisible();
	await expect.element(part('System status')).toBeVisible();
});

describe('when a part fails, the others show', () => {
	const PARTS = [
		['/api/v1/accounts', 'Accounts', 'ann@example.com'],
		['/api/v1/sync', 'Sync', 'On'],
		['/api/v1/tags', 'Tags', 'Voyages'],
		['/api/v1/devices', 'Devices', 'Phone'],
		['/api/v1/health', 'System status', 'Operational, version 1.2.3'],
		['/api/v1/jobs', 'System status', 'No running job.']
	] as const;

	it.each(PARTS)('%s', async (failing, section) => {
		delete answers[failing];
		const screen = await connected();
		const part = (name: string) => screen.getByRole('region', { name });
		await expect.element(part(section).getByText('Server unreachable')).toBeVisible();
		expect(screen.getByText('Server unreachable').elements()).toHaveLength(1);
		for (const [path, name, text] of PARTS) {
			const shown = expect.element(part(name).getByText(text, { exact: true }));
			if (path === failing) await shown.not.toBeInTheDocument();
			else await shown.toBeVisible();
		}
	});
});

it('says that the server fails when it answers an error', async () => {
	answers['/api/v1/health'] = undefined;
	const screen = await connected();
	await expect.element(screen.getByText('Server unreachable')).toBeVisible();
});

it('tightens the lists when compact', async () => {
	const screen = await connected();
	// Not the first row, which has no space above it.
	const phone = screen.getByRole('listitem').filter({ hasText: 'Phone' });
	document.documentElement.dataset.density = 'airy';
	await expect.element(phone).toHaveStyle({ paddingTop: '12px' });
	document.documentElement.dataset.density = 'compact';
	await expect.element(phone).toHaveStyle({ paddingTop: '6px' });
});

it('shows a job whose total is not known', async () => {
	answers['/api/v1/jobs'] = [
		{ id: 7, kind: 'invented', status: 'running', done: 12, total: null, failed: 0 }
	];
	const screen = await connected();
	await expect.element(screen.getByText('invented: 12', { exact: true })).toBeVisible();
	await expect.element(screen.getByText(/failed/)).not.toBeInTheDocument();
});

it('shows a running job, and how many of its mails failed', async () => {
	answers['/api/v1/jobs'] = [
		{ id: 7, kind: 'invented', status: 'running', done: 1200, total: 3000, failed: 2 }
	];
	const screen = await connected();
	await expect.element(screen.getByText('invented: 1,200 of 3,000 (2 failed)')).toBeVisible();
});

it('removes an account and follows its job to the end', async () => {
	mocks.del.mockResolvedValue({ data: { job_id: 12 }, response: { status: 202 } });
	answers['/api/v1/jobs/{id}'] = removal;
	const screen = await connected();
	const [{ onEvent }] = mocks.connectEvents.mock.calls[0] as [EventStreamOptions];
	const accounts = screen.getByRole('region', { name: 'Accounts' });
	await accounts.getByRole('button', { name: 'Actions for ann@example.com' }).click();
	await screen.getByRole('menuitem', { name: 'Remove' }).click();
	// The server no longer lists it.
	answers['/api/v1/accounts'] = { accounts: [], connectable: ['imap'] };
	await screen.getByRole('dialog').getByRole('button', { name: 'Remove' }).click();
	const row = accounts.getByRole('listitem').filter({ hasText: 'ann@example.com' });
	await expect.element(row).toMatchTextContent('Removing…');
	onEvent({ type: 'job', job: { ...removal, done: 1000, total: 1500 } });
	await expect.element(row).toMatchTextContent('Removing: 1,000 of 1,500');
	onEvent({ type: 'job', job: { ...removal, status: 'succeeded', done: 1500, total: 1500 } });
	await expect.element(accounts.getByText('No account is connected yet.')).toBeVisible();
	expect(messages.current?.text).toBe('ann@example.com is removed.');
	messages.hide();
});

/** Removes the account, whose job is number 12, and gives the section and the stream. */
async function remove() {
	const screen = await connected();
	const accounts = screen.getByRole('region', { name: 'Accounts' });
	await accounts.getByRole('button', { name: 'Actions for ann@example.com' }).click();
	await screen.getByRole('menuitem', { name: 'Remove' }).click();
	answers['/api/v1/accounts'] = { accounts: [], connectable: ['imap'] };
	await screen.getByRole('dialog').getByRole('button', { name: 'Remove' }).click();
	const [stream] = mocks.connectEvents.mock.calls[0] as [EventStreamOptions];
	return { accounts, stream };
}

it('follows no job when another device removed the account', async () => {
	mocks.del.mockResolvedValue({ error: {}, response: { status: 404 } });
	const { accounts } = await remove();
	await expect.element(accounts.getByText('No account is connected yet.')).toBeVisible();
});

it('keeps following a job that cannot be read, and forgets one that is gone', async () => {
	mocks.del.mockResolvedValue({ data: { job_id: 14 }, response: { status: 202 } });
	// Missing from the answers: the server cannot be reached.
	const { accounts, stream } = await remove();
	await expect.element(accounts.getByText('Removing…')).toBeVisible();
	answers['/api/v1/jobs/{id}'] = undefined;
	stream.onConnect();
	await expect.element(accounts.getByText('No account is connected yet.')).toBeVisible();
});

it('shows a failed removal until it is hidden', async () => {
	mocks.del.mockResolvedValue({ data: { job_id: 15 }, response: { status: 202 } });
	answers['/api/v1/jobs/{id}'] = { ...removal, id: 15, status: 'failed' };
	const { accounts } = await remove();
	await expect.element(accounts.getByText(/resumes when the server restarts/)).toBeVisible();
	await accounts.getByRole('button', { name: 'Hide' }).click();
	await expect.element(accounts.getByText('No account is connected yet.')).toBeVisible();
});

it('shows a removal that was already running', async () => {
	answers['/api/v1/jobs'] = [{ ...removal, id: 13, done: 5, total: 10 }];
	const screen = await connected();
	const accounts = screen.getByRole('region', { name: 'Accounts' });
	await expect.element(accounts.getByText('Removing: 5 of 10')).toBeVisible();
	const [{ onEvent }] = mocks.connectEvents.mock.calls[0] as [EventStreamOptions];
	onEvent({ type: 'job', job: { ...removal, id: 13, status: 'succeeded' } });
	await expect.element(accounts.getByText('Removing: 5 of 10')).not.toBeInTheDocument();
});

it('reloads the accounts when the server says that they changed', async () => {
	const screen = await connected();
	await expect.element(screen.getByText('ann@example.com')).toBeVisible();
	answers['/api/v1/accounts'] = { accounts: [], connectable: ['imap'] };
	const [{ onEvent }] = mocks.connectEvents.mock.calls[0] as [EventStreamOptions];
	onEvent({ type: 'accounts_changed' });
	await expect.element(screen.getByText('No account is connected yet.')).toBeVisible();
});

it('follows a pause set on another device', async () => {
	const screen = await connected();
	const section = screen.getByRole('region', { name: 'Sync' });
	await expect.element(section.getByRole('button', { name: 'Pause' })).toBeVisible();
	answers['/api/v1/sync'] = { paused: true, running: false, next_sync_at: null, waiting: 0 };
	const [{ onEvent }] = mocks.connectEvents.mock.calls[0] as [EventStreamOptions];
	onEvent({ type: 'sync_changed' });
	await expect.element(section.getByRole('button', { name: 'Resume' })).toBeVisible();
});

it('follows a full resync to its result, and to what it leaves to confirm', async () => {
	const resync: Schemas['JobDto'] = { ...removal, id: 30, kind: 'resync', total: 1 };
	mocks.post.mockResolvedValue({ data: { job_id: 30 } });
	answers['/api/v1/jobs/{id}'] = resync;
	const screen = await connected();
	const [{ onEvent }] = mocks.connectEvents.mock.calls[0] as [EventStreamOptions];
	const section = screen.getByRole('region', { name: 'Sync' });
	await section.getByRole('button', { name: 'Resync…' }).click();
	await screen.getByRole('dialog').getByRole('button', { name: 'Resync', exact: true }).click();
	await expect
		.element(section.getByRole('status'))
		.toMatchTextContent(/^Reading the mailboxes again/);
	// No event says that `prune` changed: the end of the job does.
	answers['/api/v1/accounts'] = {
		accounts: [
			{ ...account, prune: { status: 'suspended', missing: 240, kept: 1100, accepted: null } }
		],
		connectable: ['imap']
	};
	onEvent({ type: 'job', job: { ...resync, status: 'succeeded', done: 1, counters: { new: 2 } } });
	await expect.element(section.getByText('2 added')).toBeVisible();
	await expect.element(section.getByText(/240 mails out of 1,100/)).toBeVisible();
	expect(localStorage.getItem('unified-mailbox.resync')).toBe('30');
	// Out of reach, then unknown to the server.
	delete answers['/api/v1/jobs/{id}'];
	const [{ onConnect }] = mocks.connectEvents.mock.calls[0] as [EventStreamOptions];
	onConnect();
	await vi.waitFor(() =>
		expect(mocks.get.mock.calls.filter(([path]) => path === '/api/v1/jobs/{id}')).toHaveLength(2)
	);
	await expect.element(section.getByText('2 added')).toBeVisible();
	answers['/api/v1/jobs/{id}'] = undefined;
	onConnect();
	await expect.element(section.getByText('2 added')).not.toBeInTheDocument();
	expect(localStorage.getItem('unified-mailbox.resync')).toBeNull();
});

it('shows a resync that another device asked for', async () => {
	answers['/api/v1/jobs'] = [{ ...removal, id: 31, kind: 'resync', done: 1, total: 3 }];
	const screen = await connected();
	const section = screen.getByRole('region', { name: 'Sync' });
	await expect.element(section.getByText('Accounts done: 1 of 3')).toBeVisible();
	answers['/api/v1/jobs'] = [];
	answers['/api/v1/jobs/{id}'] = undefined;
	const [{ onConnect }] = mocks.connectEvents.mock.calls[0] as [EventStreamOptions];
	onConnect();
	await expect.element(section.getByRole('status')).not.toBeInTheDocument();
});

it('imports the history of an account, and follows its job', async () => {
	const screen = await connected();
	const group = screen.getByRole('group', { name: 'ann@example.com' });
	const history = { ...account.history, running: true, job_id: 40 };
	mocks.put.mockImplementation(() => {
		answers['/api/v1/accounts'] = {
			accounts: [{ ...account, history_enabled: true, history }],
			connectable: ['imap']
		};
		return Promise.resolve({ data: {}, response: { status: 200 } });
	});
	await group.getByRole('checkbox').click();
	await expect.element(group.getByText('Importing…')).toBeVisible();
	const [{ onEvent }] = mocks.connectEvents.mock.calls[0] as [EventStreamOptions];
	onEvent({ type: 'job', job: { ...removal, id: 40, kind: 'history_index', done: 7, total: 90 } });
	await expect.element(group.getByText('Importing: 7 of 90')).toBeVisible();
	await expect.element(group.getByRole('checkbox')).toBeChecked();
});

it('reads the pause again after changing it, without waiting for the event', async () => {
	const screen = await connected();
	const section = screen.getByRole('region', { name: 'Sync' });
	mocks.put.mockImplementation(() => {
		answers['/api/v1/sync'] = { paused: true, running: false, next_sync_at: null, waiting: 0 };
		return Promise.resolve({ data: answers['/api/v1/sync'] });
	});
	await section.getByRole('button', { name: 'Pause' }).click();
	await expect.element(section.getByRole('button', { name: 'Resume' })).toBeVisible();
});

it('has its sections in the order of the design', async () => {
	const screen = await connected();
	await expect.element(screen.getByText('Voyages')).toBeVisible();
	const titles = screen.getByRole('heading', { level: 2 }).elements();
	expect(titles.map((title) => title.textContent)).toEqual([
		'Appearance',
		'Language',
		'Accounts',
		'Sync',
		'Sorting',
		'Tags',
		'Devices',
		'System status',
		'Audit log'
	]);
});

describe('the anchor of a section', () => {
	const scroll = () => vi.spyOn(Element.prototype, 'scrollIntoView');
	let scrolled: ReturnType<typeof scroll>;
	let address: string;
	let stopMode: () => void;
	beforeEach(() => {
		// As the layout does.
		stopMode = mode.start();
		address = location.href;
		scrolled = scroll().mockImplementation(() => {});
	});
	afterEach(() => {
		stopMode();
		scrolled.mockRestore();
		history.replaceState(history.state, '', address);
	});

	it.each(['accounts', 'sync', 'tags', 'sorting'])(
		'is scrolled to once all has loaded, and only then: %s',
		async (id) => {
			history.replaceState(history.state, '', `#${id}`);
			const screen = await connected();
			await expect.element(screen.getByText('Voyages')).toBeVisible();
			await vi.waitFor(() => expect(scrolled).toHaveBeenCalledOnce());
			const section = scrolled.mock.contexts[0] as Element;
			expect(section.id).toBe(id);
			const titles = { accounts: 'Accounts', sync: 'Sync', tags: 'Tags', sorting: 'Sorting' };
			expect(section.querySelector('h2')?.textContent).toBe(titles[id as keyof typeof titles]);
			answers['/api/v1/tags'] = [{ ...tag, name: 'Journeys' }];
			const [{ onEvent }] = mocks.connectEvents.mock.calls[0] as [EventStreamOptions];
			onEvent({ type: 'tags_changed' });
			await expect.element(screen.getByText('Journeys')).toBeVisible();
			expect(scrolled).toHaveBeenCalledOnce();
		}
	);

	it('waits for the sync, which is above the others', async () => {
		let answer = () => {};
		const now = mocks.get.getMockImplementation() as (path: string) => Promise<unknown>;
		mocks.get.mockImplementation((path: string) =>
			path === '/api/v1/sync'
				? new Promise((resolve) => (answer = () => resolve(now(path))))
				: now(path)
		);
		history.replaceState(history.state, '', '#tags');
		const screen = await connected();
		await expect.element(screen.getByText('Voyages')).toBeVisible();
		await expect.element(screen.getByText('Tablet')).toBeVisible();
		expect(scrolled).not.toHaveBeenCalled();
		answer();
		await vi.waitFor(() => expect(scrolled).toHaveBeenCalledOnce());
	});

	it('waits for the mode, and does without it when it cannot be read', async () => {
		stopMode();
		history.replaceState(history.state, '', '#sorting');
		const screen = await connected();
		await expect.element(screen.getByText('Voyages')).toBeVisible();
		await expect.element(screen.getByText('Tablet')).toBeVisible();
		expect(scrolled).not.toHaveBeenCalled();
		delete answers['/api/v1/settings/mode'];
		stopMode = mode.start();
		await vi.waitFor(() => expect(scrolled).toHaveBeenCalledOnce());
	});

	it('is left alone without it', async () => {
		const screen = await connected();
		await expect.element(screen.getByText('Voyages')).toBeVisible();
		await expect.element(screen.getByText('Tablet')).toBeVisible();
		expect(scrolled).not.toHaveBeenCalled();
	});
});

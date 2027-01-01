import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { page } from 'vitest/browser';
import { render } from 'vitest-browser-svelte';
import type { components } from '../api/schema';
import { locale } from '../i18n/locale.svelte';
import { runThemeScript } from '../theme/script';
import '../ui/tokens.css';
import SyncSection from './SyncSection.svelte';

type Schemas = components['schemas'];
type Job = Schemas['JobDto'];

const mocks = vi.hoisted(() => ({ get: vi.fn(), put: vi.fn(), post: vi.fn() }));
vi.mock('../api/app', () => ({ api: { GET: mocks.get, PUT: mocks.put, POST: mocks.post } }));

const sync = (over: Partial<Schemas['SyncStatusDto']> = {}) => ({
	data: { paused: false, running: false, next_sync_at: null, waiting: 0, ...over },
	failed: false
});
const prune = (over: Partial<Schemas['PruneStateDto']> = {}): Schemas['PruneStateDto'] => ({
	status: 'suspended',
	at: '2026-12-31T09:00:00Z',
	kept: 1100,
	missing: 240,
	removed: 0,
	waiting: 0,
	accepted: null,
	total: 0,
	...over
});
const accounts = (...prunes: (Schemas['PruneStateDto'] | null)[]) => ({
	data: {
		accounts: prunes.map(
			(prune, at) =>
				({ id: at + 1, email: `ann${at + 1}@example.com`, prune }) as Schemas['AccountDto']
		),
		connectable: []
	},
	failed: false
});
const job = (over: Partial<Job> = {}): Job => ({
	id: 5,
	kind: 'resync',
	status: 'running',
	done: 0,
	failed: 0,
	total: 3,
	error: null,
	created_at: '2026-12-31T09:00:00Z',
	finished_at: null,
	...over
});
const refusal = { error: { error: { code: 'internal', message: 'invented' } } };
const FAILED = 'Something went wrong. Try again.';

beforeEach(async () => {
	mocks.get.mockReset();
	mocks.put.mockReset().mockResolvedValue({ data: sync().data });
	mocks.post.mockReset().mockResolvedValue({ data: { job_id: 8 } });
	locale.set('en');
	await runThemeScript();
	await page.viewport(1000, 700);
});
afterEach(() => vi.useRealTimers());

async function show(over: Record<string, unknown> = {}) {
	const calls = {
		onpaused: vi.fn(),
		onresync: vi.fn(),
		onconfirmed: vi.fn()
	};
	const props = { sync: sync(), accounts: accounts(null), job: null, ...calls, ...over };
	const screen = await render(SyncSection, props);
	return { screen, ...calls, button: (name: string) => screen.getByRole('button', { name }) };
}

describe('the automatic reading', () => {
	const NOW = new Date(2026, 11, 31, 14, 27);
	const next_sync_at = new Date(2026, 11, 31, 14, 32).toISOString();
	const clock = () =>
		vi.useFakeTimers({ toFake: ['Date', 'setInterval', 'clearInterval'], now: NOW });

	it.each<[string, Partial<Schemas['SyncStatusDto']>, RegExp]>([
		['its next hour', { next_sync_at }, /^Next reading at 2:32\sPM$/],
		['a next hour just over', { next_sync_at: NOW.toISOString() }, /^Next reading in a moment$/],
		['no hour yet', {}, /^On$/],
		['a cycle that runs', { running: true }, /^Reading the mailboxes…$/],
		['the pause, and the codes with it', { paused: true }, /all your devices: .*one-time codes/]
	])('says %s', async (_, over, text) => {
		clock();
		const { screen } = await show({ sync: sync(over) });
		await expect.element(screen.getByText(text)).toBeVisible();
	});

	it('sees its next hour pass', async () => {
		clock();
		const { screen } = await show({ sync: sync({ next_sync_at }) });
		await expect.element(screen.getByText(/^Next reading at/)).toBeVisible();
		vi.advanceTimersByTime(5 * 60_000);
		await expect.element(screen.getByText('Next reading in a moment')).toBeVisible();
	});

	it('changes once for two presses', async () => {
		let answer: (given: unknown) => void = () => {};
		mocks.put.mockImplementationOnce(() => new Promise((resolve) => (answer = resolve)));
		const { button, onpaused } = await show();
		await button('Pause').click();
		await expect.element(button('Pause')).toBeDisabled();
		answer({ data: sync().data });
		await expect.element(button('Pause')).toBeEnabled();
		expect(onpaused).toHaveBeenCalledOnce();
	});

	it('is being loaded, then keeps what it knew when a load fails', async () => {
		const { screen, button } = await show({ sync: { data: null, failed: false } });
		await expect.element(screen.getByText('Loading…')).toBeVisible();
		await screen.rerender({ sync: { ...sync({ paused: true }), failed: true } });
		await expect.element(screen.getByText('Server unreachable')).toBeVisible();
		await expect.element(button('Resume')).toBeVisible();
	});

	it.each([
		[false, 'Pause'],
		[true, 'Resume']
	])('when paused is %s, offers "%s"', async (paused, name) => {
		const { button, onpaused } = await show({ sync: sync({ paused }) });
		await button(name).click();
		await vi.waitFor(() => expect(onpaused).toHaveBeenCalledOnce());
		expect(mocks.put.mock.calls).toEqual([['/api/v1/sync/paused', { body: { paused: !paused } }]]);
	});

	it.each([
		['refused', () => mocks.put.mockResolvedValueOnce(refusal)],
		['cut', () => mocks.put.mockRejectedValueOnce(new TypeError('Failed to fetch'))]
	])('says that a change was %s, and lets the user try again', async (_, fail) => {
		fail();
		const { screen, button, onpaused } = await show();
		await button('Pause').click();
		await expect.element(screen.getByRole('alert')).toHaveTextContent(FAILED);
		expect(onpaused).not.toHaveBeenCalled();
		await button('Pause').click();
		await expect.element(screen.getByRole('alert')).not.toBeInTheDocument();
		expect(onpaused).toHaveBeenCalledOnce();
	});

	it('offers nothing while the state is not known', async () => {
		const { screen, button } = await show({ sync: { data: null, failed: true } });
		await expect.element(screen.getByText('Server unreachable')).toBeVisible();
		expect(button('Pause').elements()).toHaveLength(0);
	});
});

describe('the full resync', () => {
	it.each([
		[false, {}],
		[true, { sync_labels: true }]
	])('is asked for, with the tags: %s', async (labels, body) => {
		const { screen, button, onresync, onconfirmed } = await show();
		await button('Resync…').click();
		const dialog = screen.getByRole('dialog', { name: 'Resync every mailbox?' });
		await expect.element(dialog.getByText(/in simulation too/)).toBeVisible();
		const box = dialog.getByRole('checkbox');
		await expect.element(box).not.toBeChecked();
		if (labels) await box.click();
		expect(mocks.post).not.toHaveBeenCalled();
		await dialog.getByRole('button', { name: 'Resync', exact: true }).click();
		await expect.element(dialog).not.toBeInTheDocument();
		expect(mocks.post.mock.calls).toEqual([['/api/v1/sync/resync', { body }]]);
		expect(onresync).toHaveBeenCalledExactlyOnceWith(8);
		expect(onconfirmed).not.toHaveBeenCalled();
	});

	it('forgets the box of a dialog that was closed', async () => {
		const { screen, button } = await show();
		await button('Resync…').click();
		await screen.getByRole('checkbox').click();
		await button('Cancel').click();
		await button('Resync…').click();
		await expect.element(screen.getByRole('checkbox')).not.toBeChecked();
	});

	it.each([
		['refused', () => mocks.post.mockResolvedValueOnce(refusal)],
		['cut', () => mocks.post.mockRejectedValueOnce(new TypeError('Failed to fetch'))]
	])('says in its dialog that it was %s', async (_, fail) => {
		fail();
		const { screen, button, onresync } = await show();
		await button('Resync…').click();
		const dialog = screen.getByRole('dialog');
		await dialog.getByRole('button', { name: 'Resync', exact: true }).click();
		await expect.element(dialog.getByRole('alert')).toHaveTextContent(FAILED);
		expect(onresync).not.toHaveBeenCalled();
		await button('Cancel').click();
		await button('Resync…').click();
		await expect.element(dialog.getByRole('alert')).not.toBeInTheDocument();
		await dialog.getByRole('button', { name: 'Resync', exact: true }).click();
		await vi.waitFor(() => expect(onresync).toHaveBeenCalledOnce());
	});

	it('is asked for once for two presses', async () => {
		let answer: (given: unknown) => void = () => {};
		mocks.post.mockImplementationOnce(() => new Promise((resolve) => (answer = resolve)));
		const { screen, button } = await show();
		await button('Resync…').click();
		const dialog = screen.getByRole('dialog');
		const send = dialog.getByRole('button', { name: 'Resync', exact: true });
		await send.click();
		await expect.element(send).toBeDisabled();
		answer({ data: { job_id: 8 } });
		await expect.element(dialog).not.toBeInTheDocument();
		expect(mocks.post).toHaveBeenCalledOnce();
	});

	it.each<[string, Partial<Job>, string]>([
		['under way, with no account done yet', {}, 'Reading the mailboxes again…'],
		// An account that failed is behind it too.
		['under way, with accounts done', { done: 2, failed: 1 }, 'Accounts done: 2 of 3'],
		['under way, of a total unknown', { done: 1, total: null }, 'Accounts done: 1 of 1'],
		['failed', { status: 'failed' }, 'The last resync did not finish.']
	])('is %s', async (_, over, text) => {
		const { screen, button } = await show({ job: job(over) });
		await expect.element(screen.getByRole('status')).toHaveTextContent(text);
		const open = expect.element(button('Resync…'));
		if (job(over).status === 'running') await open.toBeDisabled();
		else await open.toBeEnabled();
	});

	it('says when a restart cut it, and that a pause holds the rest', async () => {
		const cut = job({ status: 'interrupted', finished_at: '2026-12-29T12:00:00Z' });
		const { screen } = await show({ job: cut, sync: sync({ paused: true }) });
		await expect
			.element(screen.getByRole('status'))
			.toMatchTextContent(/^The server restarted during the last resync, on Dec 29, 2026/);
		await expect.element(screen.getByText(/will wait until you resume/)).toBeVisible();
	});

	it('says that it waits for the resume, only while it runs', async () => {
		const text = /will wait until you resume/;
		const { screen } = await show({ job: job({ done: 1 }), sync: sync({ paused: true }) });
		await expect.element(screen.getByText(text)).toBeVisible();
		const ended = job({ status: 'succeeded', done: 3 });
		await screen.rerender({ job: ended });
		await expect.element(screen.getByText(text)).not.toBeInTheDocument();
		await screen.rerender({ job: job({ done: 1 }), sync: sync() });
		await expect.element(screen.getByText(text)).not.toBeInTheDocument();
	});

	it('gives its result', async () => {
		const counters = { new: 12, classified: 4, unclassified: 2 };
		const { screen } = await show({
			job: job({ status: 'succeeded', done: 3, finished_at: '2027-01-02T12:00:00Z', counters })
		});
		await expect
			.element(screen.getByRole('status'))
			.toMatchTextContent(/^Last resync: Jan 2, 2027/);
		await expect.element(screen.getByText('12 added')).toBeVisible();
		await expect.element(screen.getByText('4 sorted by Claude')).toBeVisible();
		await expect.element(screen.getByText('2 mails could not be sorted.')).toBeVisible();
		expect(screen.getByText('Everything was up to date.').elements()).toHaveLength(0);
	});

	it('says that it found nothing to do', async () => {
		const { screen } = await show({ job: job({ status: 'succeeded', done: 3 }) });
		await expect.element(screen.getByText('Everything was up to date.')).toBeVisible();
	});

	it('does not say so when mails wait for a confirmation', async () => {
		const { screen } = await show({
			job: job({ status: 'succeeded', done: 3, counters: { prune_suspended: 1 } }),
			accounts: accounts(prune())
		});
		await expect.element(screen.getByText(/^Last resync/)).toBeVisible();
		expect(screen.getByText('Everything was up to date.').elements()).toHaveLength(0);
	});

	it('does not say so of a warning alone', async () => {
		const { screen } = await show({ job: job({ status: 'succeeded', done: 3, failed: 1 }) });
		await expect.element(screen.getByText('1 account could not be resynced.')).toBeVisible();
		expect(screen.getByText('Everything was up to date.').elements()).toHaveLength(0);
	});
});

describe('the mails gone from a mailbox', () => {
	const SUSPENDED = /240 mails out of 1,100 are gone/;

	it.each<[string, Schemas['PruneStateDto'], RegExp]>([
		['suspended', prune(), SUSPENDED],
		['confirmed', prune({ accepted: 240 }), /you confirmed the missing mails/],
		['skipped', prune({ status: 'skipped' }), /was read in part/]
	])('are %s', async (state, given, text) => {
		const { screen, button } = await show({ accounts: accounts(null, given) });
		await expect.element(screen.getByText(text)).toMatchTextContent(/^ann2@example\.com/);
		expect(button('Check…').elements()).toHaveLength(state === 'suspended' ? 1 : 0);
	});

	it('are not spoken of when all is well', async () => {
		const { screen } = await show({ accounts: accounts(null, prune({ status: 'done' })) });
		await expect.element(screen.getByText('Full resync')).toBeVisible();
		expect(screen.getByText(/example\.com/).elements()).toHaveLength(0);
	});

	/** The same as the page shows, wrapped as `GET /accounts` answers. */
	const answered = (...prunes: Parameters<typeof accounts>) => ({ data: accounts(...prunes).data });

	it('are confirmed at the numbers read when the dialog opens', async () => {
		let answer: (given: unknown) => void = () => {};
		mocks.get.mockImplementation(() => new Promise((resolve) => (answer = resolve)));
		const { screen, button, onresync, onconfirmed } = await show({ accounts: accounts(prune()) });
		await button('Check…').click();
		const dialog = screen.getByRole('dialog', { name: 'Forget the missing mails?' });
		const confirm = dialog.getByRole('button', { name: 'Forget them' });
		await expect.element(dialog.getByText('Loading…')).toBeVisible();
		await expect.element(confirm).toBeDisabled();
		answer(answered(prune({ missing: 250 }), null, prune({ missing: 30, kept: 90 })));
		await expect.element(dialog.getByText('ann1@example.com: 250 of 1,100')).toBeVisible();
		await expect.element(dialog.getByText('ann3@example.com: 30 of 90')).toBeVisible();
		await expect
			.element(dialog.getByText(/12 hours later or more.*Nothing is deleted from your mailboxes/))
			.toBeVisible();
		await confirm.click();
		await expect.element(dialog).not.toBeInTheDocument();
		expect(mocks.get.mock.calls).toEqual([['/api/v1/accounts']]);
		expect(mocks.post.mock.calls).toEqual([
			['/api/v1/sync/resync', { body: { confirm_prune: true } }]
		]);
		expect(onresync).toHaveBeenCalledExactlyOnceWith(8);
		expect(onconfirmed).toHaveBeenCalledOnce();
	});

	it('are not confirmed at the numbers of a dialog closed before they came', async () => {
		const answers: ((given: unknown) => void)[] = [];
		mocks.get.mockImplementation(() => new Promise((resolve) => answers.push(resolve)));
		const { screen, button } = await show({ accounts: accounts(prune()) });
		await button('Check…').click();
		await button('Cancel').click();
		await button('Check…').click();
		const dialog = screen.getByRole('dialog');
		await vi.waitFor(() => expect(answers).toHaveLength(2));
		answers[0](answered(prune()));
		await new Promise((resolve) => setTimeout(resolve, 50));
		await expect.element(dialog.getByRole('button', { name: 'Forget them' })).toBeDisabled();
		answers[1](answered(prune({ missing: 250 })));
		await expect.element(dialog.getByText('ann1@example.com: 250 of 1,100')).toBeVisible();
	});

	it.each([
		['refused', () => mocks.get.mockResolvedValue({})],
		['cut', () => mocks.get.mockRejectedValue(new TypeError('Failed to fetch'))]
	])('cannot be confirmed when reading their numbers is %s', async (_, fail) => {
		fail();
		const { screen, button } = await show({ accounts: accounts(prune()) });
		await button('Check…').click();
		const dialog = screen.getByRole('dialog');
		await expect.element(dialog.getByRole('alert')).toHaveTextContent('Server unreachable');
		await expect.element(dialog.getByRole('button', { name: 'Forget them' })).toBeDisabled();
	});

	it('leave nothing to confirm when another device did it', async () => {
		mocks.get.mockResolvedValue(answered(prune({ accepted: 240 })));
		const { screen, button } = await show({ accounts: accounts(prune()) });
		await button('Check…').click();
		const dialog = screen.getByRole('dialog');
		await expect.element(dialog.getByText(/No mail waits for a confirmation/)).toBeVisible();
		await expect.element(dialog.getByRole('button', { name: 'Forget them' })).toBeDisabled();
	});

	it('say in their dialog that the confirmation was refused', async () => {
		mocks.get.mockResolvedValue(answered(prune()));
		mocks.post.mockResolvedValueOnce(refusal);
		const { screen, button, onconfirmed } = await show({ accounts: accounts(prune()) });
		await button('Check…').click();
		const dialog = screen.getByRole('dialog');
		await dialog.getByRole('button', { name: 'Forget them' }).click();
		await expect.element(dialog.getByRole('alert')).toHaveTextContent(FAILED);
		expect(onconfirmed).not.toHaveBeenCalled();
	});
});

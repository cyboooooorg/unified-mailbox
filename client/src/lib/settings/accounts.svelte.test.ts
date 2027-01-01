import { beforeEach, describe, expect, it, vi } from 'vitest';
import { page } from 'vitest/browser';
import { render } from 'vitest-browser-svelte';
import type { Removal } from '../accounts/removals';
import type { components } from '../api/schema';
import { locale } from '../i18n/locale.svelte';
import { runThemeScript } from '../theme/script';
import '../ui/tokens.css';
import AccountsSection from './AccountsSection.svelte';

type Schemas = components['schemas'];
type Account = Schemas['AccountDto'];

const mocks = vi.hoisted(() => ({
	goto: vi.fn(),
	leave: vi.fn(),
	post: vi.fn(),
	del: vi.fn(),
	put: vi.fn()
}));
vi.mock('$app/navigation', () => ({ goto: mocks.goto }));
vi.mock('../api/app', () => ({ api: { POST: mocks.post, DELETE: mocks.del, PUT: mocks.put } }));
vi.mock('../accounts/leave', () => ({ leave: mocks.leave }));

const EMAIL = 'ann@example.com';

const account = (over: Partial<Account> = {}): Account => ({
	id: 3,
	provider: 'gmail',
	email: EMAIL,
	status: 'connected',
	last_error: null,
	history_enabled: false,
	created_at: '2026-01-05T09:00:00Z',
	last_sync_at: null,
	prune: null,
	history: {
		running: false,
		job_id: null,
		indexed: 0,
		last_run_at: null,
		done_at: null,
		next_run_at: null,
		error: null
	},
	...over
});

const refused = (code: string, status = 422) => ({
	error: { error: { code, message: 'invented' } },
	response: { status }
});

beforeEach(async () => {
	for (const mock of Object.values(mocks)) mock.mockReset();
	mocks.goto.mockResolvedValue(undefined);
	locale.set('en');
	await runThemeScript();
	await page.viewport(1000, 700);
});

async function show(
	accounts: Account[],
	{
		connectable = ['gmail', 'imap', 'outlook'] as Schemas['ProviderDto'][],
		removals = [] as Removal[],
		failed = false,
		jobs = [] as Schemas['JobDto'][]
	} = {}
) {
	const onremove = vi.fn();
	const ondismiss = vi.fn();
	const onhistory = vi.fn<() => void>();
	const screen = await render(AccountsSection, {
		accounts: { data: { accounts, connectable }, failed },
		jobs,
		removals,
		onremove,
		ondismiss,
		onhistory
	});
	return { screen, onremove, ondismiss, onhistory };
}

type Screen = Awaited<ReturnType<typeof show>>['screen'];

async function choose(screen: Screen, menu: string, item: string) {
	await screen.getByRole('button', { name: menu, exact: true }).click();
	await screen.getByRole('menuitem', { name: item, exact: true }).click();
}

describe('the list', () => {
	it('says that it loads, that there is no account, or that the server fails', async () => {
		const screen = await render(AccountsSection, {
			accounts: { data: null, failed: false },
			jobs: [],
			removals: [],
			onremove: () => {},
			ondismiss: () => {},
			onhistory: () => {}
		});
		await expect.element(screen.getByText('Loading…')).toBeVisible();
		await screen.rerender({ accounts: { data: null, failed: true } });
		await expect.element(screen.getByText('Server unreachable')).toBeVisible();
		await screen.rerender({
			accounts: { data: { accounts: [], connectable: ['imap'] }, failed: false }
		});
		await expect.element(screen.getByText('No account is connected yet.')).toBeVisible();
	});

	it('keeps the accounts on screen when a later load fails', async () => {
		const { screen } = await show([account()], { failed: true });
		await expect.element(screen.getByText('Server unreachable')).toBeVisible();
		await expect.element(screen.getByText(EMAIL)).toBeVisible();
	});

	it('says the provider and the last sync', async () => {
		const { screen } = await show([account()]);
		await expect.element(screen.getByText('Gmail, not synced yet')).toBeVisible();
	});

	it('shows the problem of an account that still works, without a Reconnect button', async () => {
		const { screen } = await show([account({ last_error: 'mails_failed' })]);
		await expect.element(screen.getByText(/Some mails could not be processed/)).toBeVisible();
		await expect
			.element(screen.getByRole('button', { name: /^Reconnect/ }))
			.not.toBeInTheDocument();
	});

	it('offers Reconnect once: on the row of a refused account, else in its menu', async () => {
		const { screen } = await show([
			account(),
			account({ id: 4, email: 'bob@example.com', status: 'needs_reconnect' })
		]);
		await expect
			.element(screen.getByRole('button', { name: 'Reconnect bob@example.com' }))
			.toBeVisible();
		await screen.getByRole('button', { name: 'Actions for bob@example.com' }).click();
		await expect.element(screen.getByRole('menuitem', { name: 'Remove' })).toBeVisible();
		expect(screen.getByRole('menuitem').elements()).toHaveLength(1);
	});

	it.each([
		['below the text on a phone', 390, true],
		['beside it on a computer', 1000, false]
	])('puts Reconnect %s', async (_, width, below) => {
		await page.viewport(width, 700);
		const { screen } = await show([account({ status: 'needs_reconnect' })]);
		const text = screen
			.getByText(/Access was refused/)
			.element()
			.getBoundingClientRect();
		const button = screen
			.getByRole('button', { name: `Reconnect ${EMAIL}` })
			.element()
			.getBoundingClientRect();
		expect(button.top >= text.bottom).toBe(below);
	});
});

describe('connecting', () => {
	it('offers only what the server can connect', async () => {
		const { screen } = await show([], { connectable: ['imap'] });
		await screen.getByRole('button', { name: 'Connect an account' }).click();
		await expect.element(screen.getByRole('menuitem', { name: 'Proton Mail' })).toBeVisible();
		await expect.element(screen.getByRole('menuitem', { name: 'Gmail' })).not.toBeInTheDocument();
	});

	it('offers no form when the server has no IMAP', async () => {
		const { screen } = await show([], { connectable: ['gmail'] });
		await screen.getByRole('button', { name: 'Connect an account' }).click();
		await expect.element(screen.getByRole('menuitem', { name: 'Gmail' })).toBeVisible();
		expect(screen.getByRole('menuitem').elements()).toHaveLength(1);
	});

	it('lists the providers, another mailbox last', async () => {
		const { screen } = await show([]);
		await screen.getByRole('button', { name: 'Connect an account' }).click();
		await expect.element(screen.getByRole('menu')).toBeVisible();
		expect(
			screen
				.getByRole('menuitem')
				.elements()
				.map((item) => item.textContent)
		).toEqual(['Gmail', 'Outlook', 'Proton Mail', 'Another mailbox (IMAP)']);
	});

	it.each([
		['Proton Mail', '/settings/accounts/imap?kind=proton'],
		['Another mailbox (IMAP)', '/settings/accounts/imap?kind=other']
	])('opens the form for %s', async (item, path) => {
		const { screen } = await show([]);
		await choose(screen, 'Connect an account', item);
		await vi.waitFor(() => expect(mocks.goto).toHaveBeenCalledExactlyOnceWith(path));
	});

	it('goes to the consent page of the provider', async () => {
		mocks.post.mockResolvedValue({ data: { authorize_url: 'https://consent.example.com/' } });
		const { screen } = await show([]);
		await choose(screen, 'Connect an account', 'Outlook');
		await vi.waitFor(() =>
			expect(mocks.leave).toHaveBeenCalledExactlyOnceWith('https://consent.example.com/')
		);
		expect(mocks.post).toHaveBeenCalledExactlyOnceWith('/api/v1/accounts/connect', {
			body: { provider: 'outlook' }
		});
	});

	it('says why the server refuses, and stays', async () => {
		mocks.post.mockResolvedValue(refused('provider_not_configured'));
		const { screen } = await show([]);
		await choose(screen, 'Connect an account', 'Gmail');
		await expect
			.element(screen.getByRole('alert'))
			.toMatchTextContent('This provider is not configured on the server.');
		expect(mocks.leave).not.toHaveBeenCalled();
	});

	it('says when the server cannot be reached', async () => {
		mocks.post.mockRejectedValue(new TypeError('Failed to fetch'));
		const { screen } = await show([]);
		await choose(screen, 'Connect an account', 'Gmail');
		await expect.element(screen.getByRole('alert')).toMatchTextContent('Something went wrong');
	});
});

describe('reconnecting', () => {
	it('asks the consent of the same account', async () => {
		mocks.post.mockResolvedValue({ data: { authorize_url: 'https://consent.example.com/' } });
		const { screen } = await show([account({ status: 'needs_reconnect' })]);
		await screen.getByRole('button', { name: `Reconnect ${EMAIL}` }).click();
		await vi.waitFor(() => expect(mocks.leave).toHaveBeenCalledOnce());
		expect(mocks.post).toHaveBeenCalledExactlyOnceWith('/api/v1/accounts/{id}/reconnect', {
			params: { path: { id: 3 } }
		});
	});

	it('asks once while the request runs', async () => {
		mocks.post.mockReturnValue(new Promise(() => {}));
		const { screen } = await show([account({ status: 'needs_reconnect' })]);
		await screen.getByRole('button', { name: `Reconnect ${EMAIL}` }).click();
		await expect.element(screen.getByRole('button', { name: `Reconnect ${EMAIL}` })).toBeDisabled();
		await choose(screen, 'Connect an account', 'Gmail');
		await expect.element(screen.getByRole('menu')).not.toBeInTheDocument();
		expect(mocks.post).toHaveBeenCalledOnce();
	});

	it('opens the form of an IMAP account', async () => {
		const { screen } = await show([account({ provider: 'imap' })]);
		await choose(screen, `Actions for ${EMAIL}`, 'Reconnect');
		await vi.waitFor(() =>
			expect(mocks.goto).toHaveBeenCalledExactlyOnceWith('/settings/accounts/imap?account=3')
		);
	});
});

describe('removing', () => {
	async function ask() {
		const shown = await show([account()]);
		await choose(shown.screen, `Actions for ${EMAIL}`, 'Remove');
		const dialog = shown.screen.getByRole('dialog', { name: 'Remove this account?' });
		await expect.element(dialog).toBeVisible();
		return { ...shown, dialog };
	}

	it('asks first, with the focus on Cancel', async () => {
		const { dialog, onremove } = await ask();
		await expect.element(dialog).toMatchTextContent(/ann@example\.com.*Nothing is deleted/);
		await expect.element(dialog.getByRole('button', { name: 'Cancel' })).toHaveFocus();
		await dialog.getByRole('button', { name: 'Cancel' }).click();
		await expect.element(dialog).not.toBeInTheDocument();
		expect(mocks.del).not.toHaveBeenCalled();
		expect(onremove).not.toHaveBeenCalled();
	});

	it('gives the job to follow', async () => {
		mocks.del.mockResolvedValue({ data: { job_id: 12 }, response: { status: 202 } });
		const { dialog, onremove } = await ask();
		await dialog.getByRole('button', { name: 'Remove' }).click();
		await vi.waitFor(() => expect(onremove).toHaveBeenCalledExactlyOnceWith(account(), 12));
		expect(mocks.del).toHaveBeenCalledExactlyOnceWith('/api/v1/accounts/{id}', {
			params: { path: { id: 3 } }
		});
		await expect.element(dialog).not.toBeInTheDocument();
	});

	it('accepts that another device did it', async () => {
		mocks.del.mockResolvedValue(refused('not_found', 404));
		const { dialog, onremove } = await ask();
		await dialog.getByRole('button', { name: 'Remove' }).click();
		await vi.waitFor(() => expect(onremove).toHaveBeenCalledExactlyOnceWith(account(), null));
	});

	it.each([
		['refuses', () => Promise.resolve(refused('internal', 500))],
		['cannot be reached', () => Promise.reject(new TypeError('Failed to fetch'))]
	])('shows an error in the dialog, which stays, when the server %s', async (_, answer) => {
		mocks.del.mockImplementation(answer);
		const { screen, dialog, onremove } = await ask();
		await dialog.getByRole('button', { name: 'Remove' }).click();
		await expect.element(dialog.getByRole('alert')).toMatchTextContent('Something went wrong');
		expect(onremove).not.toHaveBeenCalled();
		// Asked again, it starts afresh.
		await dialog.getByRole('button', { name: 'Cancel' }).click();
		await expect.element(dialog).not.toBeInTheDocument();
		await choose(screen, `Actions for ${EMAIL}`, 'Remove');
		await expect.element(dialog).toBeVisible();
		await expect.element(screen.getByRole('alert')).not.toBeInTheDocument();
	});

	it('shows an account once, until the list is loaded again', async () => {
		const { screen } = await show([account()], {
			removals: [{ jobId: 1, accountId: 3, email: EMAIL, failed: false, done: 0, total: null }]
		});
		await expect.element(screen.getByRole('listitem')).toMatchTextContent('Removing…');
		expect(screen.getByRole('listitem').elements()).toHaveLength(1);
	});

	it('keeps another account with the same address', async () => {
		const { screen } = await show([account({ id: 4, provider: 'imap' })], {
			removals: [{ jobId: 1, accountId: 3, email: EMAIL, failed: true, done: 0, total: null }]
		});
		await expect
			.element(screen.getByRole('button', { name: `Actions for ${EMAIL}` }))
			.toBeVisible();
		expect(screen.getByRole('listitem').elements()).toHaveLength(2);
	});

	it('takes a failed removal off the screen', async () => {
		const { screen, ondismiss } = await show([], {
			removals: [{ jobId: 7, accountId: 3, email: EMAIL, failed: true, done: 0, total: null }]
		});
		await screen.getByRole('button', { name: 'Hide' }).click();
		expect(ondismiss).toHaveBeenCalledExactlyOnceWith(7);
	});

	it('shows under the list the error of a dialog that was closed', async () => {
		let answer: (value: unknown) => void = () => {};
		mocks.del.mockReturnValue(new Promise((resolve) => (answer = resolve)));
		const { screen, dialog } = await ask();
		await dialog.getByRole('button', { name: 'Remove' }).click();
		await dialog.getByRole('button', { name: 'Cancel' }).click();
		await expect.element(dialog).not.toBeInTheDocument();
		answer(refused('internal', 500));
		await expect.element(screen.getByRole('alert')).toMatchTextContent('Something went wrong');
	});

	it('follows the removals under way', async () => {
		const removal: Removal = {
			jobId: 1,
			accountId: 3,
			email: EMAIL,
			failed: false,
			done: 0,
			total: null
		};
		const { screen } = await show([], {
			removals: [
				removal,
				{ ...removal, jobId: 2, accountId: null, email: null, done: 1200, total: 5400 },
				{ ...removal, jobId: 3, accountId: 5, email: 'bob@example.com', failed: true }
			]
		});
		const row = (text: string) => screen.getByRole('listitem').filter({ hasText: text });
		await expect.element(row(EMAIL)).toMatchTextContent('Removing…');
		await expect.element(row('An account')).toMatchTextContent('Removing: 1,200 of 5,400');
		await expect.element(row('bob@example.com')).toMatchTextContent(/when the server restarts/);
		await expect.element(screen.getByText('No account is connected yet.')).not.toBeInTheDocument();
	});
});

describe('the import of the history', () => {
	const accepted = { data: account(), response: { status: 200 } };
	const box = (screen: Screen, email = EMAIL) =>
		screen
			.getByRole('group', { name: email })
			.getByRole('checkbox', { name: 'Import the history' });
	const loaded = (...accounts: Account[]) => ({
		accounts: { data: { accounts, connectable: [] }, failed: false }
	});

	it.each([
		['on', false, true],
		['off', true, false]
	])('is turned %s for its account only', async (_, before, enabled) => {
		mocks.put.mockResolvedValue(accepted);
		const other = account({ id: 4, email: 'bob@example.com', history_enabled: before });
		const { screen, onhistory } = await show([account(), other]);
		onhistory.mockImplementation(
			() => void screen.rerender(loaded(account(), { ...other, history_enabled: enabled }))
		);
		await box(screen, 'bob@example.com').click();
		await vi.waitFor(() => expect(onhistory).toHaveBeenCalledOnce());
		expect(mocks.put.mock.calls).toEqual([
			['/api/v1/accounts/{id}/history', { params: { path: { id: 4 } }, body: { enabled } }]
		]);
		const expected = expect.element(box(screen, 'bob@example.com'));
		if (enabled) await expected.toBeChecked();
		else await expected.not.toBeChecked();
		await expect.element(box(screen)).not.toBeChecked();
	});

	it.each([
		['refused', () => mocks.put.mockResolvedValueOnce(refused('invented', 500))],
		['cut', () => mocks.put.mockRejectedValueOnce(new TypeError('Failed to fetch'))]
	])('goes back when the change is %s, and can be tried again', async (_, fail) => {
		fail();
		mocks.put.mockResolvedValue(accepted);
		const { screen, onhistory } = await show([account()]);
		await box(screen).click();
		await expect.element(screen.getByRole('alert')).toBeVisible();
		await expect.element(box(screen)).not.toBeChecked();
		expect(onhistory).not.toHaveBeenCalled();
		await box(screen).click();
		await expect.element(screen.getByRole('alert')).not.toBeInTheDocument();
		expect(onhistory).toHaveBeenCalledOnce();
	});

	it('loads the accounts again when this one is gone, without an error', async () => {
		mocks.put.mockResolvedValue(refused('not_found', 404));
		const { screen, onhistory } = await show([account()]);
		await box(screen).click();
		await vi.waitFor(() => expect(onhistory).toHaveBeenCalledOnce());
		await expect.element(screen.getByRole('alert')).not.toBeInTheDocument();
	});

	it('stays as pressed until the accounts come, then follows them', async () => {
		mocks.put.mockResolvedValue(accepted);
		const { screen, onhistory } = await show([account()]);
		await box(screen).click();
		await vi.waitFor(() => expect(onhistory).toHaveBeenCalledOnce());
		await new Promise((resolve) => setTimeout(resolve, 50));
		await expect.element(box(screen)).toBeChecked();
		// Another device turned it off meanwhile.
		await screen.rerender(loaded(account()));
		await expect.element(box(screen)).not.toBeChecked();
	});

	it('stays as pressed when the accounts come before the answer', async () => {
		mocks.put.mockImplementation(() => new Promise(() => {}));
		const { screen } = await show([account()]);
		await box(screen).click();
		await screen.rerender(loaded(account({ last_error: 'mails_failed' })));
		await expect.element(screen.getByText(/Some mails could not be processed/)).toBeVisible();
		await expect.element(box(screen)).toBeChecked();
	});

	it('is sent for a second account while the first one waits', async () => {
		mocks.put.mockImplementation(() => new Promise(() => {}));
		const other = account({ id: 4, email: 'bob@example.com' });
		const { screen } = await show([account(), other]);
		await box(screen).click();
		await box(screen, 'bob@example.com').click();
		expect(mocks.put).toHaveBeenCalledTimes(2);
		await expect.element(box(screen)).toBeChecked();
	});

	it('waits for the import of another account', async () => {
		const history = account().history;
		const next_run_at = '2026-01-05T09:00:00Z';
		const { screen } = await show([
			account({ history_enabled: true, history: { ...history, running: true, job_id: 9 } }),
			account({
				id: 4,
				email: 'bob@example.com',
				history_enabled: true,
				history: { ...history, next_run_at }
			})
		]);
		const row = screen.getByRole('group', { name: 'bob@example.com' });
		await expect.element(row.getByText(/^The import waits for the end/)).toBeVisible();
	});

	it('sends the last of two quick presses, after the first', async () => {
		const answers: ((given: unknown) => void)[] = [];
		mocks.put.mockImplementation(() => new Promise((resolve) => answers.push(resolve)));
		const { screen } = await show([account()]);
		await box(screen).click();
		await expect.element(box(screen)).toBeChecked();
		await box(screen).click();
		await expect.element(box(screen)).not.toBeChecked();
		expect(answers).toHaveLength(1);
		answers[0](accepted);
		await vi.waitFor(() => expect(answers).toHaveLength(2));
		answers[1](accepted);
		expect(mocks.put.mock.calls.map((call: unknown[]) => call[1])).toEqual([
			{ params: { path: { id: 3 } }, body: { enabled: true } },
			{ params: { path: { id: 3 } }, body: { enabled: false } }
		]);
		await expect.element(box(screen)).not.toBeChecked();
	});

	it('shows the progress of its own job', async () => {
		const history = { ...account().history, running: true, job_id: 9 };
		const job = { kind: 'history_index', status: 'running', failed: 0, total: 50 };
		const jobs = [
			{ ...job, id: 8, done: 2 },
			{ ...job, id: 9, done: 12 }
		] as Schemas['JobDto'][];
		const { screen } = await show([account({ history_enabled: true, history })], { jobs });
		await expect.element(screen.getByText('Importing: 12 of 50')).toBeVisible();
	});

	it('shows its problem, without reading it aloud at each load', async () => {
		const history = { ...account().history, error: 'unavailable' as const };
		const { screen } = await show([account({ history_enabled: true, history })]);
		await expect.element(screen.getByText('The mailbox stopped answering.')).toBeVisible();
		expect(screen.getByRole('alert').elements()).toHaveLength(0);
	});

	it('says once what it does, when there is an account', async () => {
		const { screen } = await show([account(), account({ id: 4, email: 'bob@example.com' })]);
		const note = screen.getByText(
			/They keep the tags they have, and Claude does not sort them.*does not stop the import/
		);
		await expect.element(note).toBeVisible();
		await screen.rerender({
			...loaded(),
			removals: [{ jobId: 12, accountId: 3, email: EMAIL, failed: false, done: 0, total: null }]
		});
		await expect.element(screen.getByText('Removing…')).toBeVisible();
		await expect.element(note).not.toBeInTheDocument();
	});
});

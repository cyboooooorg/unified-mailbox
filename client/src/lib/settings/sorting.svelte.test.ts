import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { userEvent } from 'vitest/browser';
import { render } from 'vitest-browser-svelte';
import { locale } from '../i18n/locale.svelte';
import { mode } from '../mode/mode.svelte';
import { messages } from '../ui';
import SortingSection from './SortingSection.svelte';

const mocks = vi.hoisted(() => ({ get: vi.fn(), put: vi.fn() }));
vi.mock('../api/app', () => ({ api: { GET: mocks.get, PUT: mocks.put } }));

let server: string | null;
let stop: () => void;

beforeEach(() => {
	locale.set('en');
	messages.hide();
	server = 'dry_run';
	mocks.get
		.mockReset()
		.mockImplementation(() =>
			Promise.resolve({ data: server === null ? undefined : { mode: server } })
		);
	mocks.put.mockReset().mockImplementation((_, { body }: { body: { mode: string } }) => {
		server = body.mode;
		return Promise.resolve({ data: { mode: server } });
	});
	stop = () => {};
});
afterEach(() => stop());

async function open() {
	stop = mode.start();
	const screen = await render(SortingSection);
	return {
		simulation: screen.getByRole('radio', { name: 'Simulation' }),
		active: screen.getByRole('radio', { name: 'Active' }),
		dialog: screen.getByRole('dialog', { name: 'Switch to the active mode?' }),
		confirm: screen.getByRole('button', { name: 'Switch to active' }),
		cancel: screen.getByRole('button', { name: 'Cancel' }),
		screen
	};
}

it('shows the mode, and what each one does', async () => {
	const { simulation, active } = await open();
	await expect.element(simulation).toBeChecked();
	await expect.element(active).not.toBeChecked();
	await expect
		.element(simulation)
		.toHaveAccessibleDescription(
			'Claude sorts the mails without touching your mailboxes. What you ask for yourself still applies.'
		);
	await expect
		.element(active)
		.toHaveAccessibleDescription('Claude tags and files the mails in your mailboxes.');
});

it('asks before going active, with the focus on Cancel', async () => {
	const { active, simulation, dialog, confirm, cancel } = await open();
	await active.click();
	await expect.element(dialog).toBeVisible();
	await expect.element(cancel).toHaveFocus();
	for (const text of [
		'For the next mails, Claude may:',
		'put its tags on them in your mailboxes;',
		'send spam and phishing to the junk;',
		'archive the mails of the tags chosen on the server;',
		'take the mails of the senders you trust out of the junk.',
		'The mails already sorted in simulation will not be moved, but may get their tag.',
		'Claude deletes nothing for good, but a mailbox may empty its junk by itself.'
	]) {
		await expect.element(dialog.getByText(text, { exact: true })).toBeVisible();
	}
	expect(mocks.put).not.toHaveBeenCalled();
	await confirm.click();
	await expect.element(dialog).not.toBeInTheDocument();
	await expect.element(active).toBeChecked();
	await expect.element(simulation).not.toBeChecked();
	expect(mocks.put.mock.calls).toEqual([
		['/api/v1/settings/mode', { body: { mode: 'active', confirm: true } }]
	]);
	expect(messages.current?.text).toBe('Active mode: Claude now files your mails.');
});

it.each(['Cancel', 'Escape'])('stays in simulation after %s, and can ask again', async (way) => {
	const { active, simulation, dialog, cancel } = await open();
	await active.click();
	await expect.element(dialog).toBeVisible();
	if (way === 'Cancel') await cancel.click();
	else await userEvent.keyboard('{Escape}');
	await expect.element(dialog).not.toBeInTheDocument();
	await expect.element(simulation).toBeChecked();
	await expect.element(active).not.toBeChecked();
	expect(mocks.put).not.toHaveBeenCalled();
	await active.click();
	await expect.element(dialog).toBeVisible();
});

it('goes back to simulation without asking', async () => {
	server = 'active';
	const { active, simulation, dialog } = await open();
	await expect.element(active).toBeChecked();
	await simulation.click();
	await vi.waitFor(() =>
		expect(messages.current?.text).toBe(
			'Simulation: Claude will leave your mailboxes alone once what is under way ends. The mails already moved stay where they are.'
		)
	);
	await expect.element(dialog).not.toBeInTheDocument();
	await expect.element(simulation).toBeChecked();
	expect(mocks.put.mock.calls).toEqual([['/api/v1/settings/mode', { body: { mode: 'dry_run' } }]]);
});

it('says in the dialog that the change failed, and lets the user try again', async () => {
	mocks.put.mockRejectedValueOnce(new TypeError('Failed to fetch'));
	const { active, simulation, dialog, confirm, screen } = await open();
	await active.click();
	await confirm.click();
	await expect
		.element(dialog.getByRole('alert'))
		.toHaveTextContent('Something went wrong. Try again.');
	// Said once, not in the section too.
	expect(document.querySelectorAll('[role=alert]')).toHaveLength(1);
	expect(messages.current).toBeNull();
	await confirm.click();
	await expect.element(dialog).not.toBeInTheDocument();
	await expect.element(active).toBeChecked();
	await expect.element(simulation).not.toBeChecked();
	await expect.element(screen.getByRole('alert')).not.toBeInTheDocument();
});

it('forgets a failed change that is given up', async () => {
	mocks.put.mockRejectedValueOnce(new TypeError('Failed to fetch'));
	const { active, simulation, dialog, confirm, cancel, screen } = await open();
	await active.click();
	await confirm.click();
	await expect.element(dialog.getByRole('alert')).toBeVisible();
	await cancel.click();
	await expect.element(dialog).not.toBeInTheDocument();
	await expect.element(simulation).toBeChecked();
	await expect.element(screen.getByRole('alert')).not.toBeInTheDocument();
});

it('says in the section that going back failed', async () => {
	server = 'active';
	mocks.put.mockRejectedValue(new TypeError('Failed to fetch'));
	const { active, simulation, screen } = await open();
	await simulation.click();
	await expect
		.element(screen.getByRole('alert'))
		.toHaveTextContent('Something went wrong. Try again.');
	await expect.element(active).toBeChecked();
	await expect.element(simulation).not.toBeChecked();
});

/** Holds the next change until the test answers it. */
function held() {
	let answer: () => void = () => {};
	mocks.put.mockImplementationOnce(
		(_, { body }: { body: { mode: string } }) =>
			new Promise((done) => {
				answer = () => {
					server = body.mode;
					done({ data: { mode: body.mode } });
				};
			})
	);
	return () => answer();
}

it('goes back to simulation when it is cancelled while the server is being told', async () => {
	const { active, simulation, dialog, confirm, cancel } = await open();
	const activate = held();
	const simulate = held();
	await active.click();
	await confirm.click();
	await expect.element(confirm).toBeDisabled();
	await cancel.click();
	await expect.element(dialog).not.toBeInTheDocument();
	// The server hears the last word last.
	expect(mocks.put).toHaveBeenCalledTimes(1);
	activate();
	await vi.waitFor(() => expect(mocks.put).toHaveBeenCalledTimes(2));
	await vi.waitFor(() => expect(mode.current).toBe('active'));
	// The choice does not jump back to Active meanwhile, and nothing says it is.
	expect((simulation.element() as HTMLInputElement).checked).toBe(true);
	expect(messages.current).toBeNull();
	simulate();
	await vi.waitFor(() => expect(messages.current?.text).toContain('Simulation:'));
	expect(server).toBe('dry_run');
	await expect.element(simulation).toBeChecked();
	await expect.element(active).not.toBeChecked();
});

it('keeps asking when an earlier change ends behind the dialog', async () => {
	server = 'active';
	const { active, simulation, dialog, confirm } = await open();
	const simulate = held();
	await simulation.click();
	await active.click();
	await expect.element(dialog).toBeVisible();
	simulate();
	await vi.waitFor(() => expect(mode.current).toBe('dry_run'));
	await expect.element(dialog).toBeVisible();
	await expect.element(confirm).toBeEnabled();
	expect(messages.current).toBeNull();
	await confirm.click();
	await expect.element(dialog).not.toBeInTheDocument();
	expect(server).toBe('active');
	await expect.element(active).toBeChecked();
});

it('offers the choices, none selected, when the mode was never read', async () => {
	server = null;
	const { active, simulation, screen } = await open();
	await expect.element(screen.getByText('The mode could not be read.')).toBeVisible();
	await expect.element(simulation).not.toBeChecked();
	await expect.element(active).not.toBeChecked();
	await simulation.click();
	await expect.element(simulation).toBeChecked();
	await expect.element(screen.getByText('The mode could not be read.')).not.toBeInTheDocument();
	expect(server).toBe('dry_run');
});

it('keeps the choice when a later read fails, and says so', async () => {
	const { simulation, screen } = await open();
	await expect.element(simulation).toBeChecked();
	server = null;
	// Stores the mode, then fails to read it again.
	mocks.put.mockResolvedValueOnce({ data: { mode: 'dry_run' } });
	await mode.choose('dry_run');
	await expect.element(screen.getByText('The mode could not be read.')).toBeVisible();
	await expect.element(simulation).toBeChecked();
});

it('says that it loads until the mode is known', async () => {
	mocks.get.mockImplementation(() => new Promise(() => {}));
	const { simulation, screen } = await open();
	await expect.element(screen.getByText('Loading…')).toBeVisible();
	await expect.element(simulation).not.toBeInTheDocument();
});

import { createRawSnippet } from 'svelte';
import { beforeEach, expect, it, vi } from 'vitest';
import { page as browserPage } from 'vitest/browser';
import { render } from 'vitest-browser-svelte';
import { locale } from '../lib/i18n/locale.svelte';
import { runThemeScript } from '../lib/theme/script';
import { messages } from '../lib/ui';
import Layout from './+layout.svelte';

const mocks = vi.hoisted(() => ({
	goto: vi.fn(),
	page: { url: new URL('http://localhost/') },
	session: { signedIn: false, tokens: {}, signOut: vi.fn() },
	closeStream: vi.fn(),
	startStream: vi.fn(),
	startUnread: vi.fn(),
	stopUnread: vi.fn(),
	mode: { current: null as string | null, start: vi.fn() },
	stopMode: vi.fn()
}));
vi.mock('$app/navigation', () => ({ goto: mocks.goto }));
vi.mock('$app/state', () => ({ page: mocks.page }));
vi.mock('../lib/auth/session.svelte', () => ({ session: mocks.session }));
vi.mock('../lib/nav/unread.svelte', () => ({ unread: { start: mocks.startUnread } }));
vi.mock('../lib/mode/mode.svelte', () => ({ mode: mocks.mode }));
vi.mock('../lib/events/hub.svelte', () => ({ events: { start: mocks.startStream } }));

const children = createRawSnippet(() => ({ render: () => '<p>The page</p>' }));

function open(path: string, signedIn: boolean) {
	mocks.page.url = new URL(path, 'http://localhost');
	mocks.session.signedIn = signedIn;
	return render(Layout, { children, data: {}, params: {} });
}

beforeEach(async () => {
	mocks.goto.mockClear();
	mocks.closeStream.mockClear();
	mocks.startStream.mockReset().mockReturnValue(mocks.closeStream);
	mocks.stopUnread.mockClear();
	mocks.startUnread.mockReset().mockReturnValue(mocks.stopUnread);
	mocks.stopMode.mockClear();
	mocks.mode.start.mockReset().mockReturnValue(mocks.stopMode);
	mocks.mode.current = null;
	locale.set('en');
	await runThemeScript();
});

it('sends an unpaired browser to /pair', async () => {
	const screen = await open('/', false);
	expect(mocks.goto.mock.calls).toEqual([['/pair', { replaceState: true }]]);
	await expect.element(screen.getByText('The page')).not.toBeInTheDocument();
});

it('sends a paired browser away from /pair', async () => {
	const screen = await open('/pair', true);
	expect(mocks.goto.mock.calls).toEqual([['/', { replaceState: true }]]);
	await expect.element(screen.getByText('The page')).not.toBeInTheDocument();
});

it('shows the page to a paired browser', async () => {
	const screen = await open('/', true);
	await expect.element(screen.getByText('The page')).toBeVisible();
	expect(mocks.goto).not.toHaveBeenCalled();
});

it('shows the pairing page to an unpaired browser', async () => {
	const screen = await open('/pair', false);
	await expect.element(screen.getByText('The page')).toBeVisible();
	expect(mocks.goto).not.toHaveBeenCalled();
});

// A phone's in-app browser is not paired: it only shows how the consent ended.
it.each([true, false])('shows the end of a consent (paired: %s)', async (signedIn) => {
	const screen = await open('/accounts/oauth?result=denied', signedIn);
	await expect.element(screen.getByText('The page')).toBeVisible();
	expect(screen.getByRole('navigation').elements()).toHaveLength(signedIn ? 1 : 0);
	expect(mocks.goto).not.toHaveBeenCalled();
});

it('says in which language the page is', async () => {
	locale.set('fr');
	// What app.html carries, whatever the stored language.
	document.documentElement.lang = 'en';
	await open('/settings', true);
	expect(document.documentElement.lang).toBe('fr');
});

it('shows the navigation, with the current page, to a paired browser', async () => {
	const screen = await open('/settings', true);
	await expect
		.element(screen.getByRole('navigation').getByRole('link', { name: 'Settings' }))
		.toHaveAttribute('aria-current', 'page');
});

it('puts Home first', async () => {
	const screen = await open('/', true);
	const links = screen.getByRole('navigation').getByRole('link');
	await expect.element(links.first()).toHaveAttribute('aria-current', 'page');
	expect(links.elements().map((link) => link.getAttribute('href'))).toEqual([
		'/',
		'/inbox',
		'/settings'
	]);
});

it('marks Home from Statistics, which has no entry of its own', async () => {
	const screen = await open('/statistics', true);
	const links = screen.getByRole('navigation').getByRole('link');
	await expect.element(links.first()).toHaveAttribute('aria-current', 'true');
	expect(links.elements()).toHaveLength(3);
});

it('marks Settings from a page under it', async () => {
	const screen = await open('/settings/accounts/imap', true);
	await expect
		.element(screen.getByRole('navigation').getByRole('link', { name: 'Settings' }))
		.toHaveAttribute('aria-current', 'true');
});

it('keeps one event stream open while the browser is paired', async () => {
	const screen = await open('/inbox', true);
	expect(mocks.startStream).toHaveBeenCalledTimes(1);
	expect(mocks.closeStream).not.toHaveBeenCalled();
	const [{ onUnauthorized }] = mocks.startStream.mock.calls[0] as [{ onUnauthorized: () => void }];
	onUnauthorized();
	expect(mocks.session.signOut).toHaveBeenCalled();
	await screen.unmount();
	expect(mocks.closeStream).toHaveBeenCalledTimes(1);
});

it('counts the unread mails while the browser is paired', async () => {
	const screen = await open('/settings', true);
	expect(mocks.startUnread).toHaveBeenCalledTimes(1);
	expect(mocks.stopUnread).not.toHaveBeenCalled();
	await screen.unmount();
	expect(mocks.stopUnread).toHaveBeenCalledTimes(1);
});

it('follows the mode while the browser is paired', async () => {
	const screen = await open('/inbox', true);
	expect(mocks.mode.start).toHaveBeenCalledTimes(1);
	expect(mocks.stopMode).not.toHaveBeenCalled();
	await screen.unmount();
	expect(mocks.stopMode).toHaveBeenCalledTimes(1);
});

const badge = (screen: Awaited<ReturnType<typeof open>>) =>
	screen.getByRole('link', { name: 'Simulation: see the setting' });

it('shows the simulation badge next to the name, and leads to the setting', async () => {
	await browserPage.viewport(1000, 700);
	mocks.mode.current = 'dry_run';
	const screen = await open('/', true);
	await expect.element(badge(screen)).toBeVisible();
	await expect.element(badge(screen)).toHaveAttribute('href', '/settings#sorting');
	const at = badge(screen).element().getBoundingClientRect();
	const name = document.createRange();
	name.selectNode(screen.getByRole('banner').element().querySelector('.name')!.firstChild!);
	const beside = name.getBoundingClientRect();
	expect(at.left).toBeGreaterThanOrEqual(beside.right);
	expect(at.left - beside.right).toBeLessThan(20);
	expect(at.top).toBeLessThan(beside.bottom);
	expect(at.bottom).toBeGreaterThan(beside.top);
	expect(badge(screen).elements()).toHaveLength(1);
});

it.each([
	['any screen', '/settings'],
	['an open mail', '/inbox?mail=3']
])('shows the badge above %s on a phone, 44 px tall', async (_, path) => {
	await browserPage.viewport(390, 700);
	mocks.mode.current = 'dry_run';
	const screen = await open(path, true);
	await expect.element(badge(screen)).toBeVisible();
	const at = badge(screen).element().getBoundingClientRect();
	expect(at.top).toBe(0);
	expect(at.height).toBeGreaterThanOrEqual(44);
	const content = screen.getByText('The page').element();
	expect(at.bottom).toBeLessThanOrEqual(content.getBoundingClientRect().top);
	await browserPage.viewport(1000, 700);
});

it.each([
	['in active mode', 'active', true, '/'],
	['while the mode is not known', null, true, '/'],
	['on the pairing page', 'dry_run', false, '/pair']
])('shows no badge %s', async (_, current, signedIn, path) => {
	mocks.mode.current = current;
	for (const width of [390, 1000]) {
		await browserPage.viewport(width, 700);
		const screen = await open(path, signedIn);
		await expect.element(screen.getByText('The page')).toBeVisible();
		await expect.element(badge(screen)).not.toBeInTheDocument();
		await screen.unmount();
	}
});

it('opens no event stream without a pairing', async () => {
	await open('/pair', false);
	expect(mocks.startUnread).not.toHaveBeenCalled();
	expect(mocks.mode.start).not.toHaveBeenCalled();
	expect(mocks.startStream).not.toHaveBeenCalled();
});

it('shows no navigation on the pairing page', async () => {
	const screen = await open('/pair', false);
	await expect.element(screen.getByText('The page')).toBeVisible();
	await expect.element(screen.getByRole('navigation')).not.toBeInTheDocument();
});

/** Whether `first` comes before `second` for the keyboard and a screen reader. */
const comesBefore = (first: Element, second: Element) =>
	Boolean(first.compareDocumentPosition(second) & Node.DOCUMENT_POSITION_FOLLOWING);

it('reads the navigation where it is drawn: first, or after the page on a phone', async () => {
	await browserPage.viewport(1000, 700);
	const screen = await open('/settings', true);
	const content = screen.getByText('The page').element();
	const bar = () => screen.getByRole('navigation').element();
	const top = (element: Element) => element.getBoundingClientRect().top;
	expect(comesBefore(bar(), content)).toBe(true);
	expect(top(bar())).toBeLessThan(top(content));
	await browserPage.viewport(390, 700);
	await vi.waitFor(() => expect(comesBefore(content, bar())).toBe(true));
	expect(top(content)).toBeLessThan(top(bar()));
	expect(screen.getByRole('navigation').elements()).toHaveLength(1);
	// Turning a phone keeps the page as it was.
	expect(screen.getByText('The page').element()).toBe(content);
	await browserPage.viewport(1000, 700);
	await vi.waitFor(() => expect(comesBefore(bar(), content)).toBe(true));
});

it('shows the messages, above the navigation of a phone', async () => {
	await browserPage.viewport(390, 700);
	const screen = await open('/settings', true);
	messages.show('Saved.');
	await expect.element(screen.getByRole('status')).toHaveTextContent('Saved.');
	const message = screen.getByRole('status').element().firstElementChild!;
	const bar = screen.getByRole('navigation').element();
	expect(message.getBoundingClientRect().bottom).toBeLessThanOrEqual(
		bar.getBoundingClientRect().top
	);
	messages.hide();
	await browserPage.viewport(1000, 700);
});

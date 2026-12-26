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
	session: { signedIn: false }
}));
vi.mock('$app/navigation', () => ({ goto: mocks.goto }));
vi.mock('$app/state', () => ({ page: mocks.page }));
vi.mock('../lib/auth/session.svelte', () => ({ session: mocks.session }));

const children = createRawSnippet(() => ({ render: () => '<p>The page</p>' }));

function open(path: string, signedIn: boolean) {
	mocks.page.url = new URL(path, 'http://localhost');
	mocks.session.signedIn = signedIn;
	return render(Layout, { children, data: {}, params: {} });
}

beforeEach(async () => {
	mocks.goto.mockClear();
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

it('marks Settings from a page under it', async () => {
	const screen = await open('/settings/accounts/imap', true);
	await expect
		.element(screen.getByRole('navigation').getByRole('link', { name: 'Settings' }))
		.toHaveAttribute('aria-current', 'true');
});

it('shows no navigation on the pairing page', async () => {
	const screen = await open('/pair', false);
	await expect.element(screen.getByText('The page')).toBeVisible();
	await expect.element(screen.getByRole('navigation')).not.toBeInTheDocument();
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

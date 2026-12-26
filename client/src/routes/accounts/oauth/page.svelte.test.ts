import { beforeEach, expect, it, vi } from 'vitest';
import { render } from 'vitest-browser-svelte';
import { locale } from '../../../lib/i18n/locale.svelte';
import { messages } from '../../../lib/ui';
import Page from './+page.svelte';

const mocks = vi.hoisted(() => ({
	goto: vi.fn(),
	page: { url: new URL('http://localhost/') },
	session: { signedIn: true }
}));
vi.mock('$app/navigation', () => ({ goto: mocks.goto }));
vi.mock('$app/state', () => ({ page: mocks.page }));
vi.mock('../../../lib/auth/session.svelte', () => ({ session: mocks.session }));

function open(query: string, signedIn: boolean) {
	mocks.page.url = new URL(`/accounts/oauth${query}`, 'http://localhost');
	mocks.session.signedIn = signedIn;
	return render(Page);
}

beforeEach(() => {
	mocks.goto.mockReset().mockResolvedValue(undefined);
	messages.hide();
	locale.set('en');
});

it('goes back to the settings after a success, with a message', async () => {
	await open('?result=connected', true);
	expect(mocks.goto).toHaveBeenCalledExactlyOnceWith('/settings', { replaceState: true });
	expect(messages.current?.text).toBe('The account is connected.');
});

it('explains a failure, and goes back when asked', async () => {
	const screen = await open('?result=account_mismatch', true);
	await expect.element(screen.getByRole('alert')).toMatchTextContent('choose the same address');
	expect(mocks.goto).not.toHaveBeenCalled();
	await screen.getByRole('button', { name: 'Back to settings' }).click();
	expect(mocks.goto).toHaveBeenCalledExactlyOnceWith('/settings', { replaceState: true });
});

it.each([
	['?result=connected', /The account is connected/],
	['?result=denied', /The access was not granted/],
	['', /The account could not be connected/]
])('tells an unpaired browser to close the page (%s)', async (query, text) => {
	const screen = await open(query, false);
	await expect.element(screen.getByText(text)).toBeVisible();
	await expect.element(screen.getByText(/You can close this page/)).toBeVisible();
	await expect.element(screen.getByRole('button')).not.toBeInTheDocument();
	expect(mocks.goto).not.toHaveBeenCalled();
});

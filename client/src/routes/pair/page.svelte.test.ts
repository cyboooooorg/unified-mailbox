import { beforeEach, expect, it, vi } from 'vitest';
import { render } from 'vitest-browser-svelte';
import { locale } from '../../lib/i18n/locale.svelte';
import Page from './+page.svelte';

const mocks = vi.hoisted(() => ({ goto: vi.fn(), post: vi.fn(), signIn: vi.fn() }));
vi.mock('$app/navigation', () => ({ goto: mocks.goto }));
vi.mock('../../lib/api/app', () => ({ api: { POST: mocks.post } }));
vi.mock('../../lib/auth/session.svelte', () => ({ session: { signIn: mocks.signIn } }));

beforeEach(() => {
	mocks.goto.mockReset().mockResolvedValue(undefined);
	mocks.post.mockReset();
	mocks.signIn.mockReset();
	locale.set('en');
});

async function submit(name = 'My phone') {
	const screen = await render(Page);
	await screen.getByLabelText('Pairing code').fill(' ABCD-1234 ');
	await screen.getByLabelText('Device name').fill(name);
	await screen.getByRole('button', { name: 'Pair' }).click();
	return screen;
}

it('shows why the server refused the code', async () => {
	mocks.post.mockResolvedValue({ error: { error: { code: 'invalid_pairing_code' } } });
	const screen = await submit();
	await expect
		.element(screen.getByRole('alert'))
		.toHaveTextContent('This code is invalid or expired.');
	expect(mocks.signIn).not.toHaveBeenCalled();
});

it('shows a generic error when the server cannot be reached', async () => {
	mocks.post.mockRejectedValue(new TypeError('Failed to fetch'));
	const screen = await submit();
	await expect
		.element(screen.getByRole('alert'))
		.toHaveTextContent('Something went wrong. Try again.');
	await expect.element(screen.getByRole('button', { name: 'Pair' })).toBeEnabled();
});

it('refuses a blank name without asking the server', async () => {
	const screen = await submit('   ');
	await expect.element(screen.getByRole('alert')).toHaveTextContent('Enter a name.');
	expect(mocks.post).not.toHaveBeenCalled();
});

it('signs in with the token, then leaves the page', async () => {
	mocks.post.mockResolvedValue({ data: { device_id: 1, token: 'invented-token' } });
	const screen = await submit('  My phone  ');
	await vi.waitFor(() => expect(mocks.goto).toHaveBeenCalledWith('/', { replaceState: true }));
	expect(mocks.signIn).toHaveBeenCalledWith('invented-token');
	expect(mocks.post).toHaveBeenCalledWith('/api/v1/pairing', {
		body: { code: 'ABCD-1234', name: 'My phone' }
	});
	await expect.element(screen.getByRole('alert')).not.toBeInTheDocument();
});

it('disables the button while the request runs', async () => {
	let answer: (value: unknown) => void = () => {};
	mocks.post.mockReturnValue(new Promise((resolve) => (answer = resolve)));
	const screen = await submit();
	const button = screen.getByRole('button', { name: 'Pair' });
	await expect.element(button).toBeDisabled();
	answer({ error: null });
	await expect.element(button).toBeEnabled();
});

import { createRawSnippet } from 'svelte';
import { beforeEach, expect, it, vi } from 'vitest';
import { render } from 'vitest-browser-svelte';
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

beforeEach(() => {
	mocks.goto.mockClear();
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

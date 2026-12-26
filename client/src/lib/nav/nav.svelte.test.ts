import Inbox from '@lucide/svelte/icons/inbox';
import Settings from '@lucide/svelte/icons/settings';
import { beforeEach, expect, it } from 'vitest';
import { page } from 'vitest/browser';
import { render } from 'vitest-browser-svelte';
import '../ui/tokens.css';
import '../ui/base.css';
import { locale } from '../i18n/locale.svelte';
import { runThemeScript } from '../theme/script';
import { theme } from '../theme/theme.svelte';
import Nav from './Nav.svelte';

// Invented: the app has one page for now.
const items = [
	{ href: '/inbox', label: 'Inbox', icon: Inbox },
	{ href: '/settings', label: 'Settings', icon: Settings }
];

beforeEach(async () => {
	localStorage.clear();
	locale.set('en');
	await runThemeScript();
	await page.viewport(1000, 700);
});

it('marks the current page only', async () => {
	const screen = await render(Nav, { items, current: '/settings' });
	const link = (name: string) => screen.getByRole('link', { name });
	await expect.element(link('Settings')).toHaveAttribute('aria-current', 'page');
	await expect.element(link('Settings')).toHaveAttribute('href', '/settings');
	await expect.element(link('Inbox')).not.toHaveAttribute('aria-current');
});

it('shows each icon beside its label, above it on a phone without mode button', async () => {
	const screen = await render(Nav, { items, current: '/settings' });
	const icon = screen.getByRole('link', { name: 'Inbox' }).element().querySelector('svg')!;
	await expect.element(screen.getByRole('button', { name: /mode/ })).toBeVisible();
	const label = screen.getByText('Inbox').element();
	const rect = (element: Element) => element.getBoundingClientRect();
	expect(rect(icon).right).toBeLessThanOrEqual(rect(label).left);
	await page.viewport(390, 700);
	await expect.element(screen.getByRole('button', { name: /mode/ })).not.toBeInTheDocument();
	expect(rect(icon).bottom).toBeLessThanOrEqual(rect(label).top);
});

it.each([
	[1000, 38],
	[390, 44]
])('at %i px wide, its links are at least %i px tall', async (width, height) => {
	await page.viewport(width, 700);
	const screen = await render(Nav, { items, current: '/settings' });
	const box = screen.getByRole('link', { name: 'Inbox' }).element().getBoundingClientRect();
	expect(box.height).toBeGreaterThanOrEqual(height);
});

it('switches light and dark, from "same as the device" too', async () => {
	expect(theme.appearance.mode).toBe('device');
	const names = { light: 'Switch to dark mode', dark: 'Switch to light mode' };
	const first = theme.resolvedMode;
	const other = first === 'light' ? 'dark' : 'light';
	const screen = await render(Nav, { items, current: '/settings' });
	await screen.getByRole('button', { name: names[first] }).click();
	expect(theme.resolvedMode).toBe(other);
	await screen.getByRole('button', { name: names[other] }).click();
	expect(theme.resolvedMode).toBe(first);
});

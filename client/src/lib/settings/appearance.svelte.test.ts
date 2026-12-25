import { beforeEach, expect, it, vi } from 'vitest';
import { render } from 'vitest-browser-svelte';
import { locale } from '../i18n/locale.svelte';
import '../ui/tokens.css';
import { runThemeScript } from '../theme/script';
import { theme } from '../theme/theme.svelte';
import AppearanceSection from './AppearanceSection.svelte';

const root = document.documentElement;

beforeEach(() => {
	localStorage.clear();
	locale.set('en');
});

it.each([
	['Mode', 'Dark', 'mode', 'dark'],
	['Mode', 'Light', 'mode', 'light'],
	['Colours', 'Ledger', 'palette', 'ledger'],
	['Colours', 'Indigo', 'palette', 'indigo'],
	['Density', 'Compact', 'density', 'compact']
])('%s: %s applies at once', async (group, choice, attribute, value) => {
	await runThemeScript();
	const screen = await render(AppearanceSection);
	const radio = screen.getByRole('group', { name: group }).getByRole('radio', { name: choice });
	await radio.click();
	expect(root.dataset[attribute]).toBe(value);
	await expect.element(radio).toBeChecked();
});

it('goes back to the defaults', async () => {
	const stored = { mode: 'dark', palette: 'indigo', density: 'compact' };
	localStorage.setItem('unified-mailbox.appearance', JSON.stringify(stored));
	await runThemeScript();
	const screen = await render(AppearanceSection);
	for (const name of ['Same as the device', 'Highlighter', 'Airy']) {
		await screen.getByRole('radio', { name }).click();
	}
	expect(JSON.parse(localStorage.getItem('unified-mailbox.appearance') ?? '')).toEqual({
		mode: 'device',
		palette: 'highlighter',
		density: 'airy'
	});
});

it('opens on the stored choice', async () => {
	localStorage.setItem(
		'unified-mailbox.appearance',
		JSON.stringify({ mode: 'dark', palette: 'indigo', density: 'compact' })
	);
	await runThemeScript();
	const screen = await render(AppearanceSection);
	for (const name of ['Dark', 'Indigo', 'Compact']) {
		await expect.element(screen.getByRole('radio', { name })).toBeChecked();
	}
});

it('shows the colours of each palette, in the mode on screen', async () => {
	await runThemeScript();
	theme.set({ mode: 'light' });
	const screen = await render(AppearanceSection);
	const colours = (name: string) =>
		[
			...screen
				.getByRole('radio', { name })
				.element()
				.closest('label')!
				.querySelectorAll('[data-palette] > *')
		].map((part) => getComputedStyle(part).backgroundColor);
	// --bg, --accent and --hl of the spec's table.
	expect(colours('Ledger')).toEqual([
		'rgb(255, 255, 255)',
		'rgb(10, 106, 76)',
		'rgb(185, 234, 210)'
	]);
	expect(colours('Indigo')).toEqual([
		'rgb(255, 255, 255)',
		'rgb(59, 76, 200)',
		'rgb(204, 211, 255)'
	]);
	theme.set({ mode: 'dark' });
	await vi.waitFor(() =>
		expect(colours('Ledger')).toEqual([
			'rgb(16, 22, 20)',
			'rgb(95, 203, 162)',
			'rgb(127, 220, 183)'
		])
	);
});

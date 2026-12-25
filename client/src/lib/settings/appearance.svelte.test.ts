import { beforeEach, expect, it } from 'vitest';
import { render } from 'vitest-browser-svelte';
import { locale } from '../i18n/locale.svelte';
import { runThemeScript } from '../theme/script';
import AppearanceSection from './AppearanceSection.svelte';

const root = document.documentElement;

beforeEach(() => {
	localStorage.clear();
	locale.set('en');
});

it.each([
	['Mode', 'Dark', 'mode', 'dark'],
	['Mode', 'Light', 'mode', 'light'],
	['Palette', 'Ledger', 'palette', 'ledger'],
	['Palette', 'Indigo', 'palette', 'indigo'],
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

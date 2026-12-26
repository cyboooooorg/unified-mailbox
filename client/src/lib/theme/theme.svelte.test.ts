import { flushSync } from 'svelte';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { runThemeScript } from './script';
import { theme, type Appearance } from './theme.svelte';

const KEY = 'unified-mailbox.appearance';
const root = document.documentElement;

/** Opens the page on a browser that stored something, or nothing. */
async function openPage(stored?: string) {
	if (stored !== undefined) localStorage.setItem(KEY, stored);
	await runThemeScript();
}

const themeColors = () =>
	[...document.querySelectorAll('meta[name="theme-color"]')].map((meta) =>
		meta.getAttribute('content')
	);

beforeEach(() => localStorage.clear());
afterEach(() => vi.restoreAllMocks());

const DEFAULTS: Appearance = { mode: 'device', palette: 'highlighter', density: 'airy' };

describe('reading', () => {
	it('starts with the defaults', async () => {
		await openPage();
		expect(theme.appearance).toEqual(DEFAULTS);
		expect(root.dataset).toMatchObject({ palette: 'highlighter', density: 'airy' });
	});

	it('reads the stored choice', async () => {
		const stored: Appearance = { mode: 'dark', palette: 'ledger', density: 'compact' };
		await openPage(JSON.stringify(stored));
		expect(theme.appearance).toEqual(stored);
		expect(root.dataset).toMatchObject({ mode: 'dark', palette: 'ledger', density: 'compact' });
	});

	it.each(['{not json', 'null', '3', '[]'])('ignores %s', async (stored) => {
		await openPage(stored);
		expect(theme.appearance).toEqual(DEFAULTS);
	});

	it('replaces only the field it does not know', async () => {
		await openPage(JSON.stringify({ mode: 'dark', palette: 'neon', density: 'compact' }));
		expect(theme.appearance).toEqual({ mode: 'dark', palette: 'highlighter', density: 'compact' });
	});

	it('does not take a name inherited by every object for a palette', async () => {
		await openPage(JSON.stringify({ palette: 'constructor' }));
		expect(theme.appearance.palette).toBe('highlighter');
	});
});

describe('choosing', () => {
	it('stores the choice', async () => {
		await openPage();
		theme.set({ palette: 'indigo', mode: 'light' });
		expect(JSON.parse(localStorage.getItem(KEY) ?? '')).toEqual({
			mode: 'light',
			palette: 'indigo',
			density: 'airy'
		});
	});

	it('changes nothing else', async () => {
		await openPage(JSON.stringify({ mode: 'dark', palette: 'ledger', density: 'compact' }));
		theme.set({ palette: 'indigo' });
		expect(theme.appearance).toEqual({ mode: 'dark', palette: 'indigo', density: 'compact' });
		expect(root.dataset).toMatchObject({ mode: 'dark', palette: 'indigo', density: 'compact' });
	});

	it('works for the visit when the storage is refused', async () => {
		const refused = () => {
			throw new DOMException('refused', 'SecurityError');
		};
		vi.spyOn(Storage.prototype, 'getItem').mockImplementation(refused);
		vi.spyOn(Storage.prototype, 'setItem').mockImplementation(refused);
		await openPage();
		expect(theme.appearance).toEqual(DEFAULTS);
		theme.set({ mode: 'dark' });
		expect(theme.resolvedMode).toBe('dark');
		expect(root.dataset.mode).toBe('dark');
	});

	it('tells the components', async () => {
		await openPage();
		const seen: string[] = [];
		const stop = $effect.root(() => {
			$effect(() => {
				seen.push(`${theme.appearance.palette} ${theme.resolvedMode}`);
			});
		});
		theme.set({ mode: 'light' });
		flushSync();
		theme.set({ palette: 'ledger', mode: 'dark' });
		flushSync();
		stop();
		expect(seen.at(-1)).toBe('ledger dark');
	});
});

it('tells the browser which colours to use', async () => {
	await openPage();
	theme.set({ mode: 'dark', palette: 'ledger' });
	expect(root.style.colorScheme).toBe('dark');
	expect(themeColors()).toEqual(['#101614']);
	theme.set({ mode: 'light' });
	expect(root.style.colorScheme).toBe('light');
	expect(themeColors()).toEqual(['#ffffff']);
});

it.each([
	['key', KEY],
	['whole storage', null]
])('follows another tab that changed the %s', async (_, key) => {
	await openPage();
	const other: Appearance = { mode: 'dark', palette: 'ledger', density: 'compact' };
	localStorage.setItem(KEY, JSON.stringify(other));
	window.dispatchEvent(new StorageEvent('storage', { key }));
	expect(theme.appearance).toEqual(other);
	expect(root.dataset.mode).toBe('dark');
	// So a later choice here does not undo the one made there.
	theme.set({ palette: 'indigo' });
	expect(JSON.parse(localStorage.getItem(KEY) ?? '')).toEqual({ ...other, palette: 'indigo' });
});

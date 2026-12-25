import type { Page } from 'playwright';
import { afterAll, beforeAll, expect } from 'vitest';
import { eachBrowser } from './browsers';
import { serve } from './serve';

let app: Awaited<ReturnType<typeof serve>>;

beforeAll(async () => {
	app = await serve('build');
});
afterAll(() => app.close());

/** Stores an appearance as an earlier visit did. */
async function store(page: Page, appearance: Record<string, string>) {
	await page.addInitScript((value) => {
		localStorage.setItem('unified-mailbox.appearance', value);
	}, JSON.stringify(appearance));
}

const mode = (page: Page) => page.evaluate(() => document.documentElement.dataset.mode);

eachBrowser('the appearance is applied without the app', async (page, violations) => {
	await store(page, { mode: 'dark', palette: 'ledger', density: 'airy' });
	// Neither the app nor its stylesheet: only what comes before the first paint.
	await page.route('**/_app/**', (route) => route.abort());
	await page.goto(app.url);
	const root = await page.evaluate(() => ({
		...document.documentElement.dataset,
		background: getComputedStyle(document.documentElement).backgroundColor
	}));
	expect(root).toMatchObject({ mode: 'dark', palette: 'ledger', background: 'rgb(16, 22, 20)' });
	expect(await violations()).toEqual([]);
});

eachBrowser('the same as the device follows the device', async (page, violations) => {
	await page.emulateMedia({ colorScheme: 'light' });
	await page.goto(app.url);
	expect(await mode(page)).toBe('light');
	await page.emulateMedia({ colorScheme: 'dark' });
	await page.waitForFunction(() => document.documentElement.dataset.mode === 'dark');
	expect(await violations()).toEqual([]);
});

eachBrowser('a chosen mode ignores the device', async (page) => {
	await store(page, { mode: 'light', palette: 'highlighter', density: 'airy' });
	await page.emulateMedia({ colorScheme: 'light' });
	await page.goto(app.url);
	await page.emulateMedia({ colorScheme: 'dark' });
	// The page has seen the change once its own media query says so.
	await page.waitForFunction(() => matchMedia('(prefers-color-scheme: dark)').matches);
	expect(await mode(page)).toBe('light');
});

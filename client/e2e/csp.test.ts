import type { Page } from 'playwright';
import { afterAll, beforeAll } from 'vitest';
import { eachBrowser } from './browsers';
import { serve } from './serve';

let app: Awaited<ReturnType<typeof serve>>;
let strict: Awaited<ReturnType<typeof serve>>;

beforeAll(async () => {
	app = await serve('build');
	// On top of the page's own policy: refuses the announcer's attribute too.
	strict = await serve('build', { csp: "style-src-attr 'none'" });
});
afterAll(() => Promise.all([app.close(), strict.close()]));

/** Pairs an unpaired browser; the client navigation makes SvelteKit's announcer speak. */
async function pair(page: Page, url: string) {
	await page.goto(url);
	await page.waitForURL('**/pair');
	await page.getByLabel('Pairing code').fill('ABCD-1234');
	await page.getByRole('button', { name: 'Pair' }).click();
	await page.waitForURL('**/inbox');
	await page.getByRole('feed').waitFor();
	await page.getByRole('link', { name: 'Settings' }).click();
	await page.getByText('Office computer').waitFor();
}

eachBrowser('the app pairs without a CSP violation', async ({ page, violations, expect }) => {
	await pair(page, app.url);
	await page.getByText('Connected', { exact: true }).waitFor();
	const announcer = await page.locator('#svelte-announcer').boundingBox();
	expect(announcer?.width).toBe(1);
	expect(await violations()).toEqual([]);
});

eachBrowser('a blocked style attribute is reported', async ({ page, violations, expect }) => {
	await pair(page, strict.url);
	expect(await violations()).toContain('style-src-attr: inline');
});

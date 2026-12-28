import type { Page } from 'playwright';
import { afterAll, beforeAll } from 'vitest';
import { eachBrowser } from './browsers';
import { expectNothingWider } from './layout';
import { serve } from './serve';

type App = Awaited<ReturnType<typeof serve>>;

let app: App;
beforeAll(async () => {
	app = await serve('build');
});
afterAll(() => app.close());

async function open(page: Page, path: string, width: number, ready: 'feed' | 'heading' = 'feed') {
	await page.addInitScript(() => {
		localStorage.setItem('unified-mailbox.token', 'invented-token');
	});
	await page.setViewportSize({ width, height: 740 });
	await page.goto(`${app.url}${path}`);
	if (ready === 'feed') await page.getByRole('feed').waitFor();
	else await page.getByRole('heading', { level: 1 }).waitFor();
}

const focusedRow = (page: Page) =>
	page.evaluate(() => (document.activeElement as HTMLElement).getAttribute('aria-posinset'));

eachBrowser('on a phone, Back returns to the same place in the list', async (tools) => {
	const { page, expect, violations } = tools;
	await open(page, '/inbox', 360);
	await page.evaluate(() => window.scrollTo(0, 1500));
	const row = page.locator('article[aria-posinset="16"]');
	const top = () => row.evaluate((element) => element.getBoundingClientRect().top);
	const before = await top();
	await row.click();
	await page.waitForURL('**/inbox?mail=*');
	await page.getByRole('heading', { level: 1 }).waitFor();
	await expect.poll(() => page.evaluate(() => document.activeElement?.localName)).toBe('h1');
	expect(await page.evaluate(() => window.scrollY)).toBe(0);
	expect(await page.getByRole('navigation').count()).toBe(0);
	await expectNothingWider(tools);
	await page.getByRole('button', { name: 'Back' }).click();
	await page.waitForURL('**/inbox');
	await page.getByRole('feed').waitFor();
	await expect.poll(top).toBe(before);
	await expect.poll(() => focusedRow(page)).toBe('16');
	await page.getByRole('navigation').waitFor();
	// The browser's own Back and Forward too.
	await page.goForward();
	await page.getByRole('heading', { level: 1 }).waitFor();
	await page.goBack();
	await expect.poll(top).toBe(before);
	expect(await violations()).toEqual([]);
});

eachBrowser('beside the list, one Back closes after several mails', async ({ page, expect }) => {
	await open(page, '/inbox?is=unread', 1280);
	await page.locator('article[aria-posinset="1"]').click();
	await page.keyboard.press('j');
	await page.keyboard.press('j');
	await page.waitForURL('**mail=998');
	await page.goBack();
	await page.waitForURL('**/inbox?is=unread');
	await page.getByText('Choose a mail to read it.').waitFor();
	await expect.poll(() => focusedRow(page)).toBe('3');
});

eachBrowser('an address opens its mail, and closing stays in the app', async ({ page, expect }) => {
	await open(page, '/inbox?mail=999', 360, 'heading');
	await page.getByRole('heading', { name: 'Photos du week-end' }).waitFor();
	// Nothing before it in the history: closing replaces the address.
	await page.getByRole('button', { name: 'Back' }).click();
	await page.waitForURL('**/inbox');
	await page.getByRole('feed').waitFor();
	expect(new URL(page.url()).search).toBe('');
});

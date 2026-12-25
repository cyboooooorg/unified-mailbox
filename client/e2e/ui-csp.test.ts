import { readFileSync } from 'node:fs';
import type { Page } from 'playwright';
import { afterAll, beforeAll, expect } from 'vitest';
import { readPolicy } from '../scripts/csp.mjs';
import { eachBrowser } from './browsers';
import { serve } from './serve';

let gallery: Awaited<ReturnType<typeof serve>>;

beforeAll(async () => {
	const policy = readPolicy(readFileSync('build/index.html', 'utf8'));
	expect(policy).toContain("default-src 'self'");
	gallery = await serve('e2e/gallery/dist', { csp: policy });
});
afterAll(() => gallery.close());

const button = (page: Page, name: string) => page.getByRole('button', { name, exact: true });

/** Opens and closes everything that Bits UI places or locks the page for. */
async function useEverything(page: Page) {
	const dialog = page.getByRole('dialog', { name: 'Remove the account?' });
	await button(page, 'Remove').click();
	await dialog.waitFor();
	await page.keyboard.press('Escape');
	await dialog.waitFor({ state: 'detached' });
	await page.waitForFunction(() => getComputedStyle(document.body).pointerEvents === 'auto');

	const panel = page.getByRole('dialog', { name: 'Filters' });
	await button(page, 'Filters').click();
	await panel.waitFor();
	await page.keyboard.press('Escape');
	await panel.waitFor({ state: 'detached' });

	const menu = page.getByRole('menu');
	await button(page, 'More actions').click();
	await menu.waitFor();
	await page.keyboard.press('Escape');
	await menu.waitFor({ state: 'detached' });

	await button(page, 'Lock').hover();
	await page.getByRole('tooltip').filter({ hasText: 'Lock' }).waitFor();

	await button(page, 'Archive').click();
	await button(page, 'Undo').click();
	await page.getByRole('status').getByText('Back.').waitFor();
}

for (const width of [1000, 390]) {
	eachBrowser(`the components follow the policy at ${width} px`, async (page, violations) => {
		await page.setViewportSize({ width, height: 800 });
		await page.goto(gallery.url);
		await useEverything(page);
		expect(await violations()).toEqual([]);
	});
}

eachBrowser('the policy is the one that refuses a style attribute', async (page, violations) => {
	await page.goto(gallery.url);
	await button(page, 'Archive').waitFor();
	await page.evaluate(() => {
		document.body.insertAdjacentHTML('beforeend', '<p style="color: red">Refused</p>');
	});
	expect(await violations()).toEqual(['style-src-attr: inline']);
});

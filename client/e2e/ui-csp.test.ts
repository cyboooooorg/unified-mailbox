import { readFileSync } from 'node:fs';
import type { Page } from 'playwright';
import { afterAll, beforeAll } from 'vitest';
import { readPolicy } from '../scripts/csp.mjs';
import { eachBrowser } from './browsers';
import { serve } from './serve';

let gallery: Awaited<ReturnType<typeof serve>>;

beforeAll(async () => {
	const policy = readPolicy(readFileSync('build/index.html', 'utf8'));
	if (!policy.includes("default-src 'self'")) throw new Error(`No policy in the build: ${policy}`);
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
	eachBrowser(
		`the components follow the policy at ${width} px`,
		async ({ page, violations, expect }) => {
			await page.setViewportSize({ width, height: 800 });
			await page.goto(gallery.url);
			await useEverything(page);
			expect(await violations()).toEqual([]);
		}
	);
}

eachBrowser(
	'the policy is the one that refuses a style attribute',
	async ({ page, violations, expect }) => {
		await page.goto(gallery.url);
		await button(page, 'Archive').waitFor();
		await page.evaluate(() => {
			document.body.insertAdjacentHTML('beforeend', '<p style="color: red">Refused</p>');
		});
		expect(await violations()).toEqual(['style-src-attr: inline']);
	}
);

eachBrowser(
	'a finger beside a sheet closes it, and presses nothing behind',
	async ({ page, expect }) => {
		await page.goto(gallery.url);
		// "Save" is behind what the sheet dims, and shows a message when pressed.
		const save = (await button(page, 'Save').boundingBox())!;
		for (const [opener, role] of [
			['Filters', 'dialog'],
			['More actions', 'menu']
		] as const) {
			await button(page, opener).tap();
			const sheet = page.getByRole(role);
			await sheet.waitFor();
			expect(await sheet.evaluate((element) => getComputedStyle(element).outlineStyle)).toBe(
				'none'
			);
			await page.touchscreen.tap(save.x + save.width / 2, save.y + save.height / 2);
			await sheet.waitFor({ state: 'detached' });
			expect(await page.getByRole('status').textContent()).not.toContain('Saved.');
		}
		// The page answers again.
		await button(page, 'Save').tap();
		await page.getByText('Saved.').waitFor();
	},
	{ hasTouch: true, viewport: { width: 390, height: 800 } }
);

eachBrowser(
	'a sheet does not move for someone who asked for less motion',
	async ({ page, expect }) => {
		await page.goto(gallery.url);
		await button(page, 'Filters').click();
		const sheet = page.getByRole('dialog', { name: 'Filters' });
		await sheet.waitFor();
		const animation = () => sheet.evaluate((element) => getComputedStyle(element).animationName);
		expect(await animation()).toBe('none');
		await page.emulateMedia({ reducedMotion: 'no-preference' });
		expect(await animation()).not.toBe('none');
	},
	{ reducedMotion: 'reduce', viewport: { width: 390, height: 800 } }
);

eachBrowser(
	'a dialog opened from a menu with the keyboard has the focus',
	async ({ page, expect }) => {
		await page.goto(gallery.url);
		await button(page, 'More actions').focus();
		await page.keyboard.press('Enter');
		await page
			.getByRole('menuitem', { name: 'Move to inbox' })
			.and(page.locator(':focus'))
			.waitFor();
		await page.keyboard.press('ArrowDown');
		const item = page.getByRole('menuitem', { name: 'Remove the account…' });
		await item.and(page.locator(':focus')).waitFor();
		await page.keyboard.press('Enter');
		const dialog = page.getByRole('dialog', { name: 'Remove the account?' });
		await dialog.waitFor();
		// The menu gives the focus back as it closes: only what holds after that counts.
		await page.waitForTimeout(300);
		expect(await dialog.evaluate((element) => element.contains(document.activeElement))).toBe(true);
	}
);

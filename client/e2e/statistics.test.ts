import type { Page } from 'playwright';
import { afterAll, beforeAll } from 'vitest';
import { eachBrowser } from './browsers';
import { expectNothingWider } from './layout';
import { serve } from './serve';

let app: Awaited<ReturnType<typeof serve>>;
beforeAll(async () => {
	app = await serve('build');
});
afterAll(() => app.close());

async function open(page: Page, width: number, path = '/statistics') {
	await page.addInitScript(() => {
		localStorage.setItem('unified-mailbox.token', 'invented-token');
	});
	await page.setViewportSize({ width, height: 740 });
	await page.goto(app.url + path);
	await page.getByRole('heading', { level: 1 }).waitFor();
	if (path === '/statistics') await page.getByRole('heading', { level: 2 }).first().waitFor();
}

eachBrowser(
	'each number opens the inbox on as many mails',
	async ({ page, violations, expect }) => {
		await open(page, 1100);
		const numbers = page.locator('main a[href^="/inbox"]');
		/** What each link says, and what it opens. */
		const all = async () =>
			numbers.evaluateAll((links) =>
				links.map((link) => ({
					// The number is the last thing a row says; the address of a sender may hold one.
					said: /(\d+)( mails?)?$/.exec((link as HTMLElement).innerText.trim())![1],
					href: link.getAttribute('href')!
				}))
			);
		const week = await all();
		await page.locator('main button[aria-pressed]').nth(4).click();
		await page.waitForFunction(() => document.querySelector('main a[href*="from="]'));
		const day = (await all()).filter(({ href }) => href.includes('from='));
		expect(day.length).toBeGreaterThan(1);
		const kinds = [
			'date=7d',
			'tag=',
			'untagged=1',
			'account=',
			'is=phishing',
			'sender=',
			'is=tagged'
		];
		for (const kind of kinds) expect(week.some(({ href }) => href.includes(kind))).toBe(true);
		for (const { said, href } of [...week, ...day]) {
			await page.goto(app.url + href);
			await page.getByText(said === '1' ? '1 mail' : `${said} mails`, { exact: true }).waitFor();
		}
		expect(await violations()).toEqual([]);
	},
	{},
	90_000
);

eachBrowser('opens from Home, and goes back to it', async ({ page, expect }) => {
	await open(page, 360, '/');
	await page.getByRole('link', { name: 'Statistics' }).click();
	await page.getByRole('heading', { level: 1, name: 'Statistics' }).waitFor();
	expect(await page.locator('nav a[aria-current="true"]').innerText()).toBe('Home');
	await page.locator('main').getByRole('link', { name: 'Home' }).click();
	await page.waitForURL(app.url + '/');
});

eachBrowser('a day is chosen with the keyboard', async ({ page, expect }) => {
	await open(page, 1100);
	const today = page.locator('main button[aria-pressed]').last();
	await today.focus();
	await page.keyboard.press('Enter');
	expect(await today.getAttribute('aria-pressed')).toBe('true');
	await page.keyboard.press('Space');
	expect(await today.getAttribute('aria-pressed')).toBe('false');
});

for (const width of [320, 1100]) {
	eachBrowser(`Statistics fits in ${width} px, and twice as large`, async (tools) => {
		await open(tools.page, width);
		await expectNothingWider(tools);
		await tools.page.evaluate(() => {
			document.documentElement.style.fontSize = '200%';
		});
		await expectNothingWider(tools);
	});
}

eachBrowser('everything takes 44 px to a finger', async ({ page, expect }) => {
	await open(page, 360);
	const low = await page.locator('main a, main button').evaluateAll((all) =>
		all
			.map((one) => {
				const { width, height } = one.getBoundingClientRect();
				return height >= 44 && width >= 44 ? '' : `${one.textContent!.trim()} ${width}×${height}`;
			})
			.filter(Boolean)
	);
	expect(low).toEqual([]);
});

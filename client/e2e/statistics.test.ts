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

async function open(page: Page, width: number, path = '/statistics', url = app.url) {
	await page.addInitScript(() => {
		localStorage.setItem('unified-mailbox.token', 'invented-token');
	});
	await page.setViewportSize({ width, height: 740 });
	await page.goto(url + path);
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
				const { width, height: seen } = one.getBoundingClientRect();
				// A compact button catches more than what shows.
				const caught = parseFloat(getComputedStyle(one, '::after').height) || 0;
				const height = Math.max(seen, caught);
				return height >= 44 && width >= 44 ? '' : `${one.textContent.trim()} ${width}×${height}`;
			})
			.filter(Boolean)
	);
	expect(low).toEqual([]);
});

eachBrowser('"archive all" asks first, then empties the inbox of a sender', async (tools) => {
	const own = await serve('build');
	try {
		const { page, expect, violations } = tools;
		await open(page, 360, '/statistics', own.url);
		await expectNothingWider(tools);
		await page.getByRole('button', { name: 'Archive all: sender@example.com' }).click();
		const dialog = page.getByRole('dialog');
		const said = (await dialog.innerText()).match(/(\d+) mails in the inbox/)!;
		await dialog.getByRole('button', { name: 'Archive all' }).click();
		await page.getByText(`${said[1]} mails archived.`).waitFor();
		await page.goto(`${own.url}/inbox?in=inbox&spam=shown&sender=sender@example.com`);
		const left = page.getByRole('article');
		await left.first().waitFor();
		// The locked mails stay.
		expect(await left.count()).toBe(await left.filter({ hasText: 'Locked' }).count());
		expect(await violations()).toEqual([]);
	} finally {
		await own.close();
	}
});

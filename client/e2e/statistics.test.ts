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

eachBrowser('the numbers stay in one column, "archive all" or not', async ({ page, expect }) => {
	await open(page, 1100);
	const ends = (section: string) =>
		page
			.locator(`section[aria-labelledby="statistics-${section}"] .row b`)
			.evaluateAll((all) => all.map((one) => Math.round(one.getBoundingClientRect().right)));
	const [senders, unread] = [await ends('senders'), await ends('unread')];
	expect(senders.length).toBeGreaterThan(1);
	expect(unread.length).toBeGreaterThan(0);
	expect(new Set([...senders, ...unread]).size).toBe(1);
	// The button is on the line of its number, before it.
	const row = page.locator('section[aria-labelledby="statistics-senders"] li').first();
	const button = (await row.getByRole('button').boundingBox())!;
	const number = (await row.locator('b').boundingBox())!;
	expect(button.x + button.width).toBeLessThanOrEqual(number.x);
	expect(Math.abs(button.y + button.height / 2 - number.y - number.height / 2)).toBeLessThan(4);
});

eachBrowser('the chart keeps its colours when the system forces its own', async (tools) => {
	const { page, expect } = tools;
	await open(page, 1100);
	const colors = () =>
		page
			.locator('.column, .bar')
			.evaluateAll((all) => all.map((one) => getComputedStyle(one).backgroundColor));
	const before = await colors();
	expect(new Set(before).size).toBeGreaterThan(3);
	await page.emulateMedia({ forcedColors: 'active' });
	expect(await colors()).toEqual(before);
	const forced = await page.evaluate(() => matchMedia('(forced-colors: active)').matches);
	const opacity = await page
		.locator('.column')
		.first()
		.evaluate((one) => getComputedStyle(one).opacity);
	expect(opacity).toBe(forced ? '1' : '0.8');
});

eachBrowser(
	'a sender and a tag keep room for their name with large text',
	async ({ page, expect }) => {
		await open(page, 320);
		await page.evaluate(() => {
			document.documentElement.style.fontSize = '200%';
		});
		for (const section of ['senders', 'week']) {
			const widths = await page
				.locator(`section[aria-labelledby="statistics-${section}"] li .grow`)
				.evaluateAll((all) => all.map((one) => one.getBoundingClientRect().width));
			expect(widths.length).toBeGreaterThan(1);
			expect(Math.min(...widths)).toBeGreaterThan(100);
		}
	}
);

for (const width of [360, 1100]) {
	eachBrowser(`every title is 8 px above its section in ${width} px`, async ({ page, expect }) => {
		await open(page, width);
		const gaps = await page.locator('main h2').evaluateAll((all) =>
			all.map((title) => {
				const next = title.nextElementSibling!;
				// What draws the content of the week is the chart, not what holds it.
				const content = next.querySelector('[role="group"]') ?? next;
				return Math.round(
					content.getBoundingClientRect().top - title.getBoundingClientRect().bottom
				);
			})
		);
		expect(gaps.length).toBeGreaterThan(5);
		expect(new Set(gaps)).toEqual(new Set([8]));
	});
}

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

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

async function open(page: Page, width: number, url = app.url) {
	await page.addInitScript(() => {
		localStorage.setItem('unified-mailbox.token', 'invented-token');
	});
	await page.setViewportSize({ width, height: 740 });
	await page.goto(url);
	await page.getByRole('heading', { level: 1 }).waitFor();
}

/** Opens the line that gathers the warnings that ask for nothing. */
const openWarnings = (page: Page) => page.locator('main summary').click();

eachBrowser(
	'each number opens the inbox on as many mails',
	async ({ page, violations, expect }) => {
		await open(page, 1100);
		await openWarnings(page);
		// The links that say a number: not a mail, nor an account to reconnect.
		const numbers = page.locator(
			'main a:not([href*="mail="]):not([href="/settings"]):not([href="/statistics"])'
		);
		const count = await numbers.count();
		const links = await numbers.evaluateAll((all) =>
			all.map((link) => link.getAttribute('href')!.replace('/inbox', ''))
		);
		// The first three samples were received within the last two hours: one tag at least.
		const oneTag = /^\?in=everywhere&tag=\w+&date=2d$/;
		expect(links.some((link) => oneTag.test(link))).toBe(true);
		expect(links.filter((link) => !oneTag.test(link))).toEqual([
			'?is=unread&is=phishing',
			'?is=unread&is=sort_failed',
			'?is=unread&tag=important',
			'?is=unread&tag=important',
			'?is=unread&tag=personal&tag=work&tag=transaction',
			'?in=everywhere&is=tagged&date=2d',
			'?in=inbox&in=junk&tag=spam&date=2d'
		]);
		for (let at = 0; at < count; at++) {
			const said = /\d+/.exec(await numbers.nth(at).innerText())![0];
			await numbers.nth(at).click();
			await page.waitForURL('**/inbox?*');
			await page.getByText(said === '1' ? '1 mail' : `${said} mails`, { exact: true }).waitFor();
			await page.goBack();
			await page.getByRole('heading', { level: 1 }).waitFor();
			await openWarnings(page);
		}
		expect(await violations()).toEqual([]);
	},
	{},
	60_000
);

eachBrowser('a mail of Home opens in the inbox', async ({ page, expect }) => {
	await open(page, 360);
	await page
		.getByRole('link', { name: /Agence Lumière/ })
		.first()
		.click();
	await page.getByRole('heading', { name: 'Visite de mardi' }).waitFor();
	expect(new URL(page.url()).search).toBe('?is=unread&tag=important&mail=1000');
});

eachBrowser('Home follows the mails, and so does the title', async ({ page, expect }) => {
	const own = await serve('build');
	try {
		await open(page, 1100, own.url);
		await page.waitForFunction(() => document.title === '(31) Home – Unified Mailbox');
		own.arrive('Une nouvelle');
		own.publish({ type: 'mails_changed' });
		await page.waitForFunction(() => document.title === '(32) Home – Unified Mailbox');
		await page.getByRole('link', { name: /^17 mails to read/ }).waitFor();
		await page.getByRole('link', { name: 'Settings' }).click();
		await page.waitForFunction(() => document.title === '(32) Settings – Unified Mailbox');
		expect(new URL(page.url()).pathname).toBe('/settings');
	} finally {
		await own.close();
	}
});

for (const width of [320, 1100]) {
	eachBrowser(`Home fits in ${width} px, and twice as large`, async (tools) => {
		await open(tools.page, width);
		await expectNothingWider(tools);
		await openWarnings(tools.page);
		await expectNothingWider(tools);
		await tools.page.evaluate(() => {
			document.documentElement.style.fontSize = '200%';
		});
		await expectNothingWider(tools);
	});
}

eachBrowser('every link of Home is 44 px high to a finger', async ({ page, expect }) => {
	await open(page, 360);
	await openWarnings(page);
	const low = await page.locator('main a, main summary').evaluateAll((links) =>
		links
			.map((link) => {
				link.scrollIntoView({ block: 'center' });
				const { left, top, width, height } = link.getBoundingClientRect();
				const hit = (y: number) =>
					link.contains(document.elementFromPoint(left + width / 2, top + height / 2 + y));
				return hit(-21) && hit(21) ? '' : (link.textContent ?? '').trim();
			})
			.filter(Boolean)
	);
	expect(low).toEqual([]);
});

eachBrowser('the codes fit, and give 44 px to a finger', async (tools) => {
	const { page, expect } = tools;
	const own = await serve('build', { codes: true });
	try {
		await open(page, 320, own.url);
		await page.getByRole('list', { name: 'One-time codes' }).waitFor();
		await expectNothingWider(tools);
		expect(await page.locator('main a[href="/inbox?mail=1000"]').count()).toBe(1);
		for (const one of await page.locator('main button, main a[href="/inbox?mail=1000"]').all())
			expect((await one.boundingBox())!.height).toBeGreaterThanOrEqual(44);
		await page.evaluate(() => {
			document.documentElement.style.fontSize = '200%';
		});
		await expectNothingWider(tools);
	} finally {
		await own.close();
	}
});

eachBrowser('a code is copied, and its mail opens', async ({ page, violations, expect }) => {
	const own = await serve('build', { codes: true });
	try {
		await open(page, 1100, own.url);
		await page.getByRole('button', { name: /^Copy the code from .*Impôts/ }).click();
		await page.getByRole('button', { name: 'Copied' }).waitFor();
		await page.getByRole('link', { name: /Example Shop/ }).click();
		await page.getByRole('heading', { name: 'Visite de mardi' }).waitFor();
		expect(new URL(page.url()).search).toBe('?mail=1000');
		expect(await violations()).toEqual([]);
	} finally {
		await own.close();
	}
});

import { chromium, type Page } from 'playwright';
import { afterAll, beforeAll, expect, it } from 'vitest';
import { eachBrowser } from './browsers';
import { expectNothingWider } from './layout';
import { serve } from './serve';

type App = Awaited<ReturnType<typeof serve>>;

let app: App;
beforeAll(async () => {
	app = await serve('build');
});
afterAll(() => app.close());

async function open(
	page: Page,
	path: string,
	width: number,
	url = app.url,
	ready: 'feed' | 'alert' = 'feed'
) {
	await page.addInitScript(() => {
		localStorage.setItem('unified-mailbox.token', 'invented-token');
	});
	await page.setViewportSize({ width, height: 740 });
	await page.goto(`${url}${path}`);
	await page.getByRole(ready).waitFor();
}

/** A server of its own, for a test that changes its mails. */
async function withServer(run: (own: App) => Promise<void>) {
	const own = await serve('build');
	try {
		await run(own);
	} finally {
		await own.close();
	}
}

eachBrowser('the app opens on the inbox', async ({ page, violations, expect }) => {
	await open(page, '/', 1100);
	expect(new URL(page.url()).pathname).toBe('/inbox');
	await page.getByText('52 mails').waitFor();
	expect(await violations()).toEqual([]);
});

eachBrowser('filters live in the address, and Back undoes them', async (tools) => {
	const { page, violations, expect } = tools;
	await open(page, '/inbox', 360);
	await page.getByRole('button', { name: 'Filters' }).click();
	await page.getByRole('checkbox', { name: 'Unread' }).click();
	await page.waitForURL('**/inbox?is=unread');
	// The panel stays open: another filter may follow.
	await page.getByRole('button', { name: /^Show \d+ mails$/ }).click();
	await page.getByRole('dialog').waitFor({ state: 'detached' });
	await page.getByRole('button', { name: 'Remove the filter Unread' }).waitFor();
	await expectNothingWider(tools);
	await page.goBack();
	await page.waitForURL('**/inbox');
	await page.getByText('52 mails').waitFor();
	expect(await page.getByRole('button', { name: 'Remove the filter Unread' }).count()).toBe(0);
	expect(await violations()).toEqual([]);
});

eachBrowser('nothing is cut on a small phone, with large text too', async (tools) => {
	const { page } = tools;
	await open(page, '/inbox?spam=shown&folder=1:Maison/Travaux', 360);
	const largeText = (size: string) =>
		page.evaluate((value) => {
			document.documentElement.style.fontSize = value;
		}, size);
	await expectNothingWider(tools);
	await largeText('200%');
	await expectNothingWider(tools);
	await page.getByRole('button', { name: 'Filters' }).click();
	await page.getByRole('dialog').waitFor();
	await expectNothingWider(tools);
	await largeText('');
	await page.keyboard.press('Escape');
	await page.getByRole('button', { name: 'Select', exact: true }).click();
	await page.getByRole('article').first().click();
	await page.getByText('1 selected').waitFor();
	await expectNothingWider(tools);
});

eachBrowser('marking a selection read, then undoing it', ({ page, expect, violations }) =>
	withServer(async (own) => {
		await open(page, '/inbox', 360, own.url);
		const unread = page.locator('article .unread');
		const before = await unread.count();
		await page.getByRole('button', { name: 'Select', exact: true }).click();
		await page.getByRole('article').nth(0).click();
		await page.getByRole('article').nth(1).click();
		await page.getByRole('button', { name: 'Mark as read' }).click();
		expect(await unread.count()).toBe(before - 2);
		await page.getByRole('button', { name: 'Undo' }).click();
		expect(await unread.count()).toBe(before);
		await page.reload();
		await page.getByRole('feed').waitFor();
		expect(await unread.count()).toBe(before);
		expect(await violations()).toEqual([]);
	})
);

eachBrowser('a failure can be tried again', ({ page, expect }) =>
	withServer(async (own) => {
		// Without the event stream: once connected, the list loads again by itself.
		await page.route('**/api/v1/events', (route) => route.abort());
		own.fail(true);
		await open(page, '/inbox', 360, own.url, 'alert');
		own.fail(false);
		await page.getByRole('button', { name: 'Try again' }).click();
		await page.getByRole('feed').waitFor();
		expect(await page.getByRole('alert').count()).toBe(0);
	})
);

eachBrowser('other filters start again from the first mail', async ({ page, expect }) => {
	await open(page, '/inbox?is=unread', 1100);
	await page.locator('article:focus').waitFor();
	await page.keyboard.press('j');
	await page.keyboard.press('j');
	await page.getByRole('button', { name: 'Remove the filter Unread' }).click();
	await page.getByText('52 mails').waitFor();
	const stop = page.locator('article[tabindex="0"]');
	expect(await stop.getAttribute('aria-posinset')).toBe('1');
});

eachBrowser('a mail that arrives shows, or asks when the list is scrolled', ({ page, expect }) =>
	withServer(async (own) => {
		await open(page, '/inbox', 1100, own.url);
		own.arrive('Invented arrival one');
		own.publish({ type: 'mails_changed' });
		await page.getByText('Invented arrival one').waitFor();
		await page.evaluate(() => window.scrollTo(0, 900));
		own.arrive('Invented arrival two');
		own.publish({ type: 'mails_changed' });
		const refresh = page.getByRole('button', { name: 'The list changed. Refresh' });
		await refresh.waitFor();
		// Seen from far down the list.
		expect((await refresh.boundingBox())!.y).toBeLessThan(200);
		expect(await page.getByText('Invented arrival two').count()).toBe(0);
		await refresh.click();
		await page.getByText('Invented arrival two').waitFor();
		expect(await page.evaluate(() => window.scrollY)).toBe(0);
	})
);

/** Firefox has no such mode in Playwright; the case is that of a phone, all the same. */
it('no tooltip stays after a tap on a phone', async () => {
	const browser = await chromium.launch();
	try {
		const phone = { viewport: { width: 390, height: 800 }, hasTouch: true, isMobile: true };
		const page = await browser.newPage({ locale: 'en-US', ...phone });
		await open(page, '/inbox', 390);
		await page.getByRole('button', { name: 'Select', exact: true }).tap();
		await page.getByRole('article').first().tap();
		// Filters takes the place of this button, under the finger.
		await page.getByRole('button', { name: /^Mark as/ }).tap();
		await page.getByRole('button', { name: 'Filters' }).waitFor();
		await page.waitForTimeout(700);
		expect(await page.getByRole('tooltip').count()).toBe(0);
	} finally {
		await browser.close();
	}
});

it('a row hides no button from a finger on a wide screen', async () => {
	const browser = await chromium.launch();
	try {
		const tablet = { viewport: { width: 844, height: 740 }, hasTouch: true, isMobile: true };
		const page = await browser.newPage({ locale: 'en-US', ...tablet });
		await open(page, '/inbox', 844);
		expect(await page.locator('article button').count()).toBe(0);
	} finally {
		await browser.close();
	}
});

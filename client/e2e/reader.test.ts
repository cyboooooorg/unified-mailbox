import { readFile } from 'node:fs/promises';
import type { Page, Route } from 'playwright';
import { afterAll, beforeAll } from 'vitest';
import { eachBrowser, type Tools } from './browsers';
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
	ready: 'feed' | 'heading' = 'feed',
	on: App = app
) {
	await page.addInitScript(() => {
		localStorage.setItem('unified-mailbox.token', 'invented-token');
	});
	await page.setViewportSize({ width, height: 740 });
	await page.goto(`${on.url}${path}`);
	if (ready === 'feed') await page.getByRole('feed').waitFor();
	else await page.locator('#open-subject').waitFor();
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
	await page.locator('#open-subject').waitFor();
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
	await page.locator('#open-subject').waitFor();
	await page.goBack();
	await expect.poll(top).toBe(before);
	expect(await violations()).toEqual([]);
});

eachBrowser('beside the list, one Back closes after several mails', async ({ page, expect }) => {
	// A server of its own: a mail read in one browser leaves the unread mails of the others.
	const own = await serve('build');
	try {
		await open(page, '/inbox?is=unread', 1280, 'feed', own);
		await page.locator('article[aria-posinset="1"]').click();
		await page.waitForURL('**mail=1000');
		await page.keyboard.press('j');
		await page.keyboard.press('j');
		await page.waitForURL('**mail=998');
		await page.goBack();
		await page.waitForURL('**/inbox?is=unread');
		await page.getByText('Choose a mail to read it.').waitFor();
		await expect.poll(() => focusedRow(page)).toBe('3');
	} finally {
		await own.close();
	}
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

/** The requests that leave our server; none is let through. */
async function outside(page: Page) {
	const seen: string[] = [];
	await page.route(
		(url) => url.origin !== new URL(app.url).origin,
		(route) => {
			seen.push(route.request().url());
			return route.abort();
		}
	);
	return seen;
}

/** What the page can read of the mail, which no script of its own can change. */
const inMail = <T>(page: Page, read: (document: Document) => T) =>
	page.evaluate<T>(`(${read.toString()})(document.querySelector('iframe').contentDocument)`);

async function openMail(page: Page, id: number, width = 1280) {
	await open(page, `/inbox?mail=${id}&spam=shown`, width, 'heading');
	await page.locator('.space.shown iframe').waitFor();
}

const pictures = (page: Page) =>
	inMail(page, (mail) => [...mail.images].map((image) => image.naturalWidth));

eachBrowser('a mail is read after 1.5 s, then closed', async ({ page, expect, violations }) => {
	const own = await serve('build');
	try {
		await page.addInitScript(() => {
			localStorage.setItem('unified-mailbox.token', 'invented-token');
		});
		await page.setViewportSize({ width: 1280, height: 740 });
		await page.goto(`${own.url}/inbox`);
		const row = page.locator('article[aria-posinset="2"]');
		// Both before the click: a timer started late would pass otherwise.
		const marked = page.waitForRequest((request) => request.method() === 'PUT');
		const start = Date.now();
		await row.click();
		await marked;
		expect(Date.now() - start).toBeGreaterThan(1200);
		await expect.poll(() => row.locator('.unread').count()).toBe(0);
		await page.locator('.reader').getByRole('button', { name: 'Mark as unread' }).waitFor();
		await page.keyboard.press('Escape');
		await page.getByText('Choose a mail to read it.').waitFor();
		expect(await violations()).toEqual([]);
	} finally {
		await own.close();
	}
});

eachBrowser('a hostile document runs nothing and asks for nothing', async ({ page, expect }) => {
	const seen = await outside(page);
	await openMail(page, 994);
	const mail = page.frameLocator('iframe');
	await mail.getByText('Hostile and invented.').waitFor();
	const before = page.url();
	await mail.getByRole('button', { name: 'Send the form' }).click();
	await page.waitForTimeout(500);
	await mail.getByText('Hostile and invented.').waitFor();
	expect(await page.title()).toMatch(/^\(\d+\) Inbox – Unified Mailbox$/);
	expect(page.url()).toBe(before);
	expect(seen).toEqual([]);
});

eachBrowser('images load on demand, and nothing goes outside', async (tools) => {
	const { page, expect, violations } = tools;
	const seen = await outside(page);
	await openMail(page, 1000);
	// The one the mail holds shows; the remote one has no source yet.
	await expect.poll(() => pictures(page)).toEqual([120, 0]);
	const entries = await page.evaluate(() => history.length);
	await page.getByRole('button', { name: 'Load images (1)' }).click();
	await expect.poll(() => pictures(page)).toEqual([120, 528]);
	expect(await page.evaluate(() => history.length)).toBe(entries);
	expect(seen).toEqual([]);
	expect(await violations()).toEqual([]);
});

eachBrowser('the images of a trusted sender show at once', async ({ page, expect }) => {
	await openMail(page, 999);
	await expect.poll(() => pictures(page)).toEqual([120, 528]);
	expect(await page.getByRole('button', { name: /Load images/ }).count()).toBe(0);
});

eachBrowser('a link of the mail opens the panel at it', async ({ page, expect, violations }) => {
	await openMail(page, 1000);
	const before = page.url();
	await page.frameLocator('iframe').getByText('Écrire à l’agence').click();
	const copy = page.getByRole('button', { name: 'Copy mailto:contact@example.org' });
	await expect.poll(() => copy.evaluate((one) => one === document.activeElement)).toBe(true);
	await copy.click();
	await page.getByText(/Address copied|could not be copied/).waitFor();
	expect(page.url()).toBe(before);
	expect(await violations()).toEqual([]);
});

eachBrowser('the keys work from inside the mail', async ({ page, expect }) => {
	await openMail(page, 1000);
	await page.frameLocator('iframe').getByRole('heading').click();
	await page.keyboard.press('j');
	await page.waitForURL('**mail=999**');
	await page.locator('.space.shown iframe').waitFor();
	await page.frameLocator('iframe').getByRole('heading').click();
	await page.keyboard.press('/');
	await page.waitForFunction(() => document.activeElement?.getAttribute('role') === 'searchbox');
	await page.frameLocator('iframe').getByRole('heading').click();
	await page.keyboard.press('Escape');
	await page.getByText('Choose a mail to read it.').waitFor();
	expect(new URL(page.url()).searchParams.get('mail')).toBeNull();
});

/** The frame holds its whole document: no scroll bar of its own. */
const fits = (page: Page) =>
	inMail(page, (mail) => {
		const root = mail.documentElement;
		return root.scrollHeight <= root.clientHeight + 1 && root.scrollWidth <= root.clientWidth + 1;
	});
const frameHeight = async (page: Page) => (await page.locator('.sizer').boundingBox())!.height;

eachBrowser('a long mail is as tall as its content, at any width', async ({ page, expect }) => {
	await openMail(page, 995);
	await expect.poll(() => fits(page)).toBe(true);
	const wide = await frameHeight(page);
	expect(wide).toBeGreaterThan(2000);
	await page.setViewportSize({ width: 360, height: 740 });
	await expect.poll(() => frameHeight(page)).toBeGreaterThan(wide);
	await expect.poll(() => fits(page)).toBe(true);
});

eachBrowser('a wide mail is scaled to 60 %, then scrolls in its own space', async (tools) => {
	const { page, expect } = tools;
	await openMail(page, 998, 360);
	await expect.poll(() => fits(page)).toBe(true);
	const frame = page.locator('iframe');
	expect(await frame.evaluate((one) => getComputedStyle(one).transform)).toMatch(
		/^matrix\(0\.6, 0, 0, 0\.6,/
	);
	const [scroll, client] = await page
		.locator('.space')
		.evaluate((space) => [space.scrollWidth, space.clientWidth]);
	expect(scroll).toBeGreaterThan(client + 300);
	expect(await frameHeight(page)).toBeLessThan(400);
	const [whole, shown] = await page.evaluate(() => [
		document.documentElement.scrollWidth,
		document.documentElement.clientWidth
	]);
	expect(whole).toBe(shown);
});

eachBrowser('nothing is wider than a phone, and its targets are 44 px', async (tools) => {
	const { page, expect, violations } = tools;
	await openMail(page, 1000, 360);
	await expectNothingWider(tools);
	// What a press reaches, not what shows: a compact button looks smaller than what it catches.
	const missed = (buttons: Element[]) => ({
		count: buttons.length,
		missed: buttons
			.filter((one) => {
				one.scrollIntoView({ block: 'center' });
				const { left, top, width, height } = one.getBoundingClientRect();
				return [-21.5, 21.5].some((from) => {
					const y = top + height / 2 + from;
					return !one.contains(document.elementFromPoint(left + width / 2, y));
				});
			})
			.map((one) => one.textContent || one.getAttribute('aria-label'))
	});
	const above = await page.locator('main button:visible').evaluateAll(missed);
	expect(above.count).toBeGreaterThan(3);
	expect(above.missed).toEqual([]);
	await page.getByRole('button', { name: 'Links (2)' }).click();
	const panel = page.getByRole('dialog');
	await panel.getByRole('button').first().waitFor();
	const copies = panel.getByRole('button');
	await expect.poll(() => copies.evaluateAll(missed)).toEqual({ count: 2, missed: [] });
	expect(await violations()).toEqual([]);
});

eachBrowser('a mail stays on white in dark mode', async ({ page, expect }) => {
	await page.emulateMedia({ colorScheme: 'dark' });
	await openMail(page, 1000);
	expect(await inMail(page, (mail) => getComputedStyle(mail.documentElement).backgroundColor)).toBe(
		'rgb(255, 255, 255)'
	);
	expect(
		await page.locator('iframe').evaluate((one) => getComputedStyle(one).backgroundColor)
	).toBe('rgb(255, 255, 255)');
});

eachBrowser('a link the list does not hold shows all the same', async ({ page, expect }) => {
	await openMail(page, 1000);
	await page.frameLocator('iframe').getByText('Mentions').click();
	const panel = page.getByRole('dialog');
	await panel.getByText('The link you clicked').waitFor();
	const copy = panel.getByRole('button', { name: 'Copy https://example.org/agence/mentions' });
	await expect.poll(() => copy.evaluate((one) => one === document.activeElement)).toBe(true);
});

const DOCUMENT = '**/api/v1/mail-views/document*';

for (const [how, fail] of [
	['is cut off', (route: Route) => route.abort()],
	['is an empty 404', (route: Route) => route.fulfill({ status: 404, body: '' })]
] as const) {
	// Firefox does not say that a document is cut off: it waits for the 10 s, twice.
	eachBrowser(
		`a document that ${how} gives the text, then a new view`,
		async (tools) => {
			const { page, expect } = tools;
			const views: string[] = [];
			page.on('request', (request) => {
				if (request.method() === 'POST') views.push(request.url());
			});
			await page.route(DOCUMENT, fail);
			await open(page, '/inbox?mail=1000', 1280, 'heading');
			await page.getByText('The formatted mail could not be loaded.').waitFor({ timeout: 25_000 });
			await page.getByText('Merci de confirmer votre visite').last().waitFor();
			expect(await page.locator('iframe').count()).toBe(0);
			await page.unroute(DOCUMENT);
			await page.getByRole('button', { name: 'Try again' }).click();
			await page.locator('.space.shown iframe').waitFor();
			expect(views).toHaveLength(2);
			// The same after plain text, with a view the server has forgotten.
			await page.route(DOCUMENT, fail);
			await page.getByRole('button', { name: 'Plain text' }).click();
			await page.getByRole('button', { name: 'Formatted' }).click();
			await page.getByText('The formatted mail could not be loaded.').waitFor({ timeout: 25_000 });
		},
		{},
		60_000
	);
}

/** The row of that place shows on the screen, with the focus. */
async function expectRowBack(page: Page, place: string, expect: Tools['expect']) {
	await expect.poll(() => focusedRow(page)).toBe(place);
	await expect
		.poll(() =>
			page.locator(`article[aria-posinset="${place}"]`).evaluate((row) => {
				const { top, bottom } = row.getBoundingClientRect();
				return top >= 0 && bottom <= window.innerHeight;
			})
		)
		.toBe(true);
}

eachBrowser('after a reload of a mail on a phone, Back shows its row', async ({ page, expect }) => {
	await open(page, '/inbox', 360);
	await page.locator('article[aria-posinset="30"]').click();
	await page.locator('#open-subject').waitFor();
	await page.reload();
	await page.locator('#open-subject').waitFor();
	await page.getByRole('button', { name: 'Back' }).click();
	await page.waitForURL('**/inbox');
	await expectRowBack(page, '30', expect);
});

eachBrowser('closing a mail opened by its address shows its row', async ({ page, expect }) => {
	// The thirtieth of the list, which hides spam.
	await open(page, '/inbox?mail=967', 360, 'heading');
	await page.getByRole('button', { name: 'Back' }).click();
	await page.waitForURL('**/inbox');
	await expect.poll(() => focusedRow(page)).not.toBeNull();
	const place = await focusedRow(page);
	const id = await page.evaluate(() => document.activeElement!.getAttribute('data-id'));
	expect(id).toBe('967');
	await expectRowBack(page, place!, expect);
});

eachBrowser(
	'dark rules of a mail do not apply, and a lost image says what it was',
	async (tools) => {
		const { page, expect } = tools;
		await page.emulateMedia({ colorScheme: 'dark' });
		await openMail(page, 992);
		expect(await inMail(page, (mail) => getComputedStyle(mail.body).backgroundColor)).toBe(
			'rgba(0, 0, 0, 0)'
		);
		expect(await page.locator('iframe').evaluate((one) => getComputedStyle(one).colorScheme)).toBe(
			'light'
		);
		const lost = page.waitForResponse((response) => response.url().includes('/mail-views/image'));
		await page.getByRole('button', { name: 'Load images (1)' }).click();
		expect((await lost).status()).toBe(404);
		const image = page.frameLocator('iframe').getByRole('img', { name: 'Plan du quartier' });
		await image.waitFor();
		expect(await image.evaluate((one: HTMLImageElement) => one.naturalWidth)).toBe(0);
	}
);

for (const width of [1280, 360]) {
	eachBrowser(`the browser saves a file of a mail, at ${width} px`, async (tools) => {
		const { page, expect, violations } = tools;
		await open(page, '/inbox?mail=999', width, 'heading');
		await page.getByRole('heading', { name: '4 attachments' }).waitFor();
		await expectNothingWider(tools);
		const saved = async (act: () => Promise<void>) => {
			const [download] = await Promise.all([page.waitForEvent('download'), act()]);
			return {
				name: download.suggestedFilename(),
				text: await readFile(await download.path(), 'utf8')
			};
		};
		const plain = await saved(() => page.getByRole('button', { name: /Programme/ }).click());
		// WebKit writes `_` for a space on some systems.
		expect(plain.name.replaceAll('_', ' ')).toBe(
			'Programme complet du week-end à la montagne, version définitive relue par tous.pdf'
		);
		expect(plain.text).toBe('an invented document');
		// A risky one asks first.
		await page.getByRole('button', { name: /^Download Budget/ }).click();
		const dialog = page.getByRole('dialog', { name: /^Download .*Budget.*xlsm/ });
		await dialog.waitFor();
		expect(await dialog.evaluate((box) => box.scrollWidth - box.clientWidth)).toBe(0);
		await expect
			.poll(() => page.evaluate(() => document.activeElement?.textContent?.trim()))
			.toBe('Cancel');
		const risky = await saved(() =>
			dialog.getByRole('button', { name: 'Download anyway' }).click()
		);
		expect(risky).toEqual({
			name: 'Budget_previsionnel_du_week-end_relu_par_tous.xlsm',
			text: 'an invented sheet'
		});
		// Still the app, on the same mail.
		expect(new URL(page.url()).search).toBe('?mail=999');
		await page.getByRole('heading', { name: 'Photos du week-end' }).waitFor();
		expect(await violations()).toEqual([]);
	});
}

eachBrowser('late attachments leave the text in place beside the list', async (tools) => {
	const { page, expect } = tools;
	let give = () => {};
	const held = new Promise<void>((resolve) => (give = resolve));
	await page.route('**/mails/999/attachments', async (route) => {
		await held;
		await route.continue();
	});
	await open(page, '/inbox?mail=999', 1280, 'heading');
	await page.setViewportSize({ width: 1280, height: 400 });
	const frame = page.locator('iframe');
	await frame.waitFor();
	const top = () => frame.evaluate((element) => element.getBoundingClientRect().top);
	await page.locator('.reader').evaluate((element) => element.scrollTo(0, 250));
	expect(await page.locator('.reader').evaluate((element) => element.scrollTop)).toBe(250);
	const before = await top();
	give();
	await page.locator('#attachments').waitFor({ state: 'attached' });
	await expect.poll(async () => Math.abs((await top()) - before)).toBeLessThan(2);
	expect(await page.locator('.reader').evaluate((element) => element.scrollTop)).toBeGreaterThan(
		300
	);
});

eachBrowser('a refused address leaves the app on screen', async ({ page, expect }) => {
	const token = crypto.randomUUID();
	await open(page, '/inbox?mail=999', 1280, 'heading');
	await page.route('**/attachment-links', (route) =>
		route.fulfill({
			json: { url: `/api/v1/attachments/download?t=${token}`, expires_at: '2026-01-05T09:00:00Z' }
		})
	);
	await page.getByRole('button', { name: /Programme/ }).click();
	await expect.poll(() => app.refused(token)).toBe(true);
	await page.evaluate(() => new Promise((resolve) => setTimeout(resolve, 100)));
	expect(new URL(page.url()).pathname).toBe('/inbox');
	await page.getByRole('heading', { name: 'Photos du week-end' }).waitFor();
});

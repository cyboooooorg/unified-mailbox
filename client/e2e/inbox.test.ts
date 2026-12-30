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

for (const width of [360, 1100]) {
	eachBrowser(`a search adds chips, and Back undoes it, at ${width} px`, async (tools) => {
		const { page, violations, expect } = tools;
		await open(page, '/inbox', width);
		const field = page.getByRole('searchbox', { name: 'Search the mails' });
		await field.fill('from:lumiere est:non-lu visite');
		await field.press('Enter');
		await page.waitForURL('**/inbox?q=visite&by=lumiere&in=everywhere&is=unread');
		await page.getByRole('button', { name: 'Remove the filter From lumiere' }).waitFor();
		await page.getByRole('button', { name: 'Remove the filter Unread' }).waitFor();
		const names = page.getByRole('article').filter({ hasText: 'Agence Lumière' });
		await names.first().waitFor();
		expect(await names.count()).toBe(await page.getByRole('article').count());
		await expectNothingWider(tools);
		await page.getByRole('button', { name: 'Remove the filter “visite”' }).click();
		await page.waitForURL('**/inbox?by=lumiere&in=everywhere&is=unread');
		await field.fill('avant:hier');
		await field.press('Enter');
		await page.getByRole('alert').waitFor();
		await expectNothingWider(tools);
		await page.goBack();
		await page.waitForURL('**/inbox?q=visite&**');
		await page.goBack();
		await page.waitForURL('**/inbox');
		await page.getByText('52 mails').waitFor();
		expect(await violations()).toEqual([]);
	});
}

eachBrowser('going up the list, no mail stops under the bar', async ({ page, expect }) => {
	// Two lines of chips: a bar taller than usual.
	await open(page, '/inbox?spam=shown&is=unread&date=30d&account=1&account=2', 1100);
	const rows = page.getByRole('article');
	await rows.nth(15).focus();
	for (let at = 14; at >= 2; at--) {
		await page.keyboard.press('k');
		const [bar, row, focused] = await page.evaluate(() => [
			document.querySelector('.top')!.getBoundingClientRect().bottom,
			document.activeElement!.getBoundingClientRect().top,
			document.activeElement!.getAttribute('aria-posinset')
		]);
		expect(focused).toBe(String(at + 1));
		expect(row, `mail ${at + 1}`).toBeGreaterThanOrEqual(bar);
	}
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

for (const width of [360, 1100]) {
	eachBrowser(`archiving a mail, then undoing it, at ${width} px`, (tools) =>
		withServer(async (own) => {
			const { page, expect, violations } = tools;
			await open(page, '/inbox', width, own.url);
			await page.getByRole('article').nth(1).click();
			await page.getByRole('heading', { name: 'Photos du week-end' }).waitFor();
			await expectNothingWider(tools);
			await page.getByRole('button', { name: 'Archive', exact: true }).last().click();
			const next = page.getByRole('heading', { name: /^Votre commande/ });
			if (width === 360) await page.getByRole('feed').waitFor();
			else await next.waitFor();
			await page.getByText('51 mails').waitFor();
			await page.getByText('Mail archived.').waitFor();
			await page.getByRole('button', { name: 'Undo' }).click();
			await page.getByText('Action undone.').waitFor();
			await page.getByText('52 mails').waitFor();
			await page.reload();
			await page.getByText('Photos du week-end').first().waitFor({ state: 'attached' });
			expect(await violations()).toEqual([]);
		})
	);
}

eachBrowser('the buttons of a row take no width from its text', (tools) =>
	withServer(async (own) => {
		const { page, expect } = tools;
		await open(page, '/inbox', 1100, own.url);
		const row = page.getByRole('article').nth(1);
		const [whole, text] = [(await row.boundingBox())!, (await row.locator('.mail').boundingBox())!];
		// Its own padding, 8 px, is all that is left.
		expect(whole.x + whole.width - text.x - text.width).toBeLessThan(10);
		const shown = () => row.locator('.actions').evaluate((one) => getComputedStyle(one).opacity);
		await row.focus();
		expect(await shown()).toBe('0');
		await page.keyboard.press('Tab');
		expect(await shown()).toBe('1');
		await page.getByRole('heading', { level: 1 }).first().click();
		await row.hover();
		expect(await shown()).toBe('1');
		expect(await row.locator('.mail').boundingBox()).toEqual(text);
	})
);

eachBrowser('locking the open mail on a phone, then undoing it', (tools) =>
	withServer(async (own) => {
		const { page, expect, violations } = tools;
		await open(page, '/inbox', 360, own.url);
		await page.getByRole('article').nth(1).click();
		await page.getByRole('heading', { name: 'Photos du week-end' }).waitFor();
		await page.getByRole('button', { name: 'More actions' }).click();
		await page.getByRole('menuitem', { name: 'Lock', exact: true }).click();
		await page.getByText('Mail locked. Automatic sorting will not move it.').waitFor();
		const fact = page.getByText('No automatic action moves this mail.');
		await fact.waitFor();
		await expectNothingWider(tools);
		await page.getByRole('button', { name: 'Undo' }).click();
		await page.getByText('Action undone.').waitFor();
		await fact.waitFor({ state: 'detached' });
		expect(await violations()).toEqual([]);
	})
);

eachBrowser('locking a mail from its row, and with the key, on a computer', (tools) =>
	withServer(async (own) => {
		const { page, expect, violations } = tools;
		await open(page, '/inbox', 1100, own.url);
		const row = page.getByRole('article').nth(1);
		await row.hover();
		await row.getByRole('button', { name: 'Lock', exact: true }).click();
		const padlock = row.getByText('Locked', { exact: true });
		await padlock.waitFor({ state: 'attached' });
		await page.mouse.move(0, 0);
		await expectNothingWider(tools);
		await page.keyboard.press('z');
		await padlock.waitFor({ state: 'detached' });
		await page.getByText('Action undone.').waitFor();
		await page.keyboard.press('v');
		await padlock.waitFor({ state: 'attached' });
		await page.getByRole('button', { name: 'Select', exact: true }).click();
		await row.click({ position: { x: 150, y: 20 } });
		await page
			.getByRole('article')
			.nth(2)
			.click({ position: { x: 150, y: 20 } });
		await page.getByRole('button', { name: 'More actions' }).click();
		// The message of the first lock may still show: only the answer says it is done.
		const answered = page.waitForResponse(/\/api\/v1\/mails\/(\d+\/)?lock$/);
		await page.getByRole('menuitem', { name: 'Lock', exact: true }).click();
		await page.getByText('Mail locked. Automatic sorting will not move it.').waitFor();
		await answered;
		await page.reload();
		await padlock.waitFor({ state: 'attached' });
		await page
			.getByRole('article')
			.nth(2)
			.getByText('Locked', { exact: true })
			.waitFor({ state: 'attached' });
		expect(await violations()).toEqual([]);
	})
);

for (const width of [360, 1100]) {
	eachBrowser(`muting a conversation, then undoing it, at ${width} px`, (tools) =>
		withServer(async (own) => {
			const { page, expect, violations } = tools;
			await open(page, '/inbox', width, own.url);
			await page.getByRole('article').nth(1).click();
			const subject = page.getByRole('heading', { name: 'Photos du week-end' });
			await subject.waitFor();
			await page.getByRole('button', { name: 'More actions' }).click();
			await page.getByRole('menuitem', { name: 'Mute the conversation' }).waitFor();
			await expectNothingWider(tools);
			await page.getByRole('menuitem', { name: 'Mute the conversation' }).click();
			await page.getByText('Conversation muted. 8 mails archived.').waitFor();
			if (width === 360) await page.getByRole('feed').waitFor();
			else await page.getByRole('heading', { name: /^Votre commande/ }).waitFor();
			// One of them is on the next page: the server says that the list changed.
			own.publish({ type: 'mails_changed' });
			await page.getByText('44 mails').waitFor();
			// Beside the list, the next mail is open: a wide one scrolls in its own frame.
			if (width === 360) await expectNothingWider(tools);
			await page.getByRole('button', { name: 'Undo' }).click();
			await page.getByText('Action undone.').waitFor();
			await page.getByText('52 mails').waitFor();
			expect(await violations()).toEqual([]);
		})
	);
}

for (const width of [360, 1100]) {
	eachBrowser(`changing the tag of a mail, then undoing it, at ${width} px`, (tools) =>
		withServer(async (own) => {
			const { page, expect, violations } = tools;
			await open(page, '/inbox', width, own.url);
			await page.getByRole('article').nth(1).click();
			const filed = page.getByRole('button', { name: /: change the tag$/ });
			await filed.click();
			const current = page.getByRole('menuitemradio', { name: 'Personal' });
			await current.waitFor();
			expect(await current.getAttribute('aria-checked')).toBe('true');
			await expectNothingWider(tools);
			await page.getByRole('menuitemradio', { name: 'Work' }).click();
			await page.getByText('Tag: Work.').waitFor();
			// The facts are read again.
			const corrected = page.getByText('Corrected by you. Claude had said: Personal.');
			await corrected.waitFor();
			await expectNothingWider(tools);
			await page.getByRole('button', { name: 'Undo' }).click();
			await page.getByText('Action undone.').waitFor();
			await page.getByRole('button', { name: 'Personal: change the tag' }).waitFor();
			await corrected.waitFor({ state: 'detached' });
			expect(await violations()).toEqual([]);
		})
	);
}

eachBrowser('the tags open with their key, from far down a mail too', (tools) =>
	withServer(async (own) => {
		const { page, expect, violations } = tools;
		await open(page, '/inbox', 1100, own.url);
		await page.getByRole('article').first().click();
		await page.getByRole('button', { name: 'Important: change the tag' }).waitFor();
		await page.mouse.move(0, 0);
		await page.locator('.reader').evaluate((pane) => pane.scrollTo(0, pane.scrollHeight));
		await page.keyboard.press('l');
		const one = page.getByRole('menuitemradio', { name: 'Important' });
		await one.waitFor();
		const box = (await one.boundingBox())!;
		expect(box.y).toBeGreaterThan(0);
		expect(box.y + box.height).toBeLessThan(740);
		await page.keyboard.press('Escape');
		await one.waitFor({ state: 'detached' });
		// The keys of the list still work.
		await page.keyboard.press('j');
		await page.getByRole('button', { name: 'Personal: change the tag' }).waitFor();
		expect(await violations()).toEqual([]);
	})
);

eachBrowser('clearing the phishing flag of a mail, then undoing it, on a phone', (tools) =>
	withServer(async (own) => {
		const { page, expect, violations } = tools;
		await open(page, '/inbox?spam=shown', 360, own.url);
		await page.getByRole('article').nth(3).click();
		const warning = page.getByText('This mail looks like phishing.');
		await warning.waitFor();
		await expectNothingWider(tools);
		await page.getByRole('button', { name: 'Not phishing' }).click();
		await page.getByText('No longer marked as phishing.').waitFor();
		await warning.waitFor({ state: 'detached' });
		await page.getByRole('button', { name: 'Undo' }).click();
		await warning.waitFor();
		expect(await violations()).toEqual([]);
	})
);

for (const width of [360, 1100]) {
	eachBrowser(`confirming a spam, from a selection and in the mail, at ${width} px`, (tools) =>
		withServer(async (own) => {
			const { page, expect, violations } = tools;
			await open(page, '/inbox?in=junk', width, own.url);
			await page.getByRole('button', { name: 'Select', exact: true }).click();
			const row = page.getByRole('article').first();
			await row.click({ position: { x: 150, y: 20 } });
			await page.getByRole('button', { name: 'More actions' }).click();
			await page.getByRole('menuitem', { name: 'Confirm spam' }).click();
			await page.getByText('Spam confirmed. It stays in the junk.').waitFor();
			await row.click();
			const fact = page.getByText('Confirmed by you.');
			await fact.waitFor();
			await expectNothingWider(tools);
			await page.getByRole('button', { name: 'Undo' }).click();
			await fact.waitFor({ state: 'detached' });
			await page.getByRole('button', { name: 'More actions' }).click();
			await page.getByRole('menuitem', { name: 'Confirm spam' }).click();
			await fact.waitFor();
			expect(await violations()).toEqual([]);
		})
	);
}

eachBrowser('finding a muted conversation again, and unmuting it', (tools) =>
	withServer(async (own) => {
		const { page, expect, violations } = tools;
		await open(page, '/inbox', 1100, own.url);
		await page.locator('article:focus').waitFor();
		await page.keyboard.press('j');
		await page.keyboard.press('m');
		await page.getByText('Conversation muted. 8 mails archived.').waitFor();
		await page.goto(`${own.url}/inbox?in=everywhere&is=muted`);
		await page.getByText('8 mails', { exact: true }).waitFor();
		await page.getByRole('button', { name: 'Remove the filter Muted' }).waitFor();
		const row = page.getByRole('article').first();
		await row.getByText('Muted', { exact: true }).waitFor({ state: 'attached' });
		await row.click();
		const fact = page.getByText(
			'Muted: its next mails go straight to the archive, without Claude.'
		);
		await fact.waitFor();
		await page.keyboard.press('m');
		await page.getByText('Conversation unmuted. Its next mails will be sorted as usual.').waitFor();
		await fact.waitFor({ state: 'detached' });
		expect(await page.getByRole('button', { name: 'Undo' }).count()).toBe(0);
		own.publish({ type: 'mails_changed' });
		await page.getByText('0 mails', { exact: true }).waitFor();
		// The open one stays until it is closed.
		expect(await page.getByRole('article').count()).toBe(1);
		await page.keyboard.press('Escape');
		await row.waitFor({ state: 'detached' });
		expect(await violations()).toEqual([]);
	})
);

eachBrowser('the bar of a selection fits a small phone, and its menu works', (tools) =>
	withServer(async (own) => {
		const { page, expect, violations } = tools;
		await open(page, '/inbox', 360, own.url);
		await page.getByRole('button', { name: 'Select', exact: true }).click();
		await page.getByRole('article').nth(0).click();
		await page.getByRole('article').nth(1).click();
		await expectNothingWider(tools);
		await page.getByRole('button', { name: 'More actions' }).click();
		await page.getByRole('menuitem', { name: 'Spam', exact: true }).click();
		await page.getByText('2 mails moved to junk.').waitFor();
		await page.getByText('50 mails').waitFor();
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

// From 900 px the list scrolls in its own pane; below, the window does.
for (const [width, pane] of [
	[1100, '#mail-list'],
	[800, null]
] as const) {
	const name = `a mail that arrives shows, or asks when the list is scrolled, at ${width} px`;
	eachBrowser(name, ({ page, expect }) =>
		withServer(async (own) => {
			await open(page, '/inbox', width, own.url);
			const scrolled = () =>
				page.evaluate(
					(selector) => (selector ? document.querySelector(selector)!.scrollTop : window.scrollY),
					pane
				);
			own.arrive('Invented arrival one');
			own.publish({ type: 'mails_changed' });
			await page.getByText('Invented arrival one').waitFor();
			await page.evaluate((selector) => {
				(selector ? document.querySelector(selector)! : window).scrollTo(0, 900);
			}, pane);
			expect(await scrolled()).toBe(900);
			own.arrive('Invented arrival two');
			own.publish({ type: 'mails_changed' });
			const refresh = page.getByRole('button', { name: 'The list changed. Refresh' });
			await refresh.waitFor();
			// Seen from far down the list; on a computer, under the navigation and the search too.
			expect((await refresh.boundingBox())!.y).toBeLessThan(width < 600 ? 170 : 220);
			expect(await page.getByText('Invented arrival two').count()).toBe(0);
			await refresh.click();
			await page.getByText('Invented arrival two').waitFor();
			expect(await scrolled()).toBe(0);
		})
	);
}

eachBrowser('the two panes fill the window and scroll apart', async (tools) => {
	const { page, expect, violations } = tools;
	await open(page, '/inbox', 900);
	for (const width of [900, 1100, 1600]) {
		await page.setViewportSize({ width, height: 740 });
		await page.getByRole('separator').waitFor();
		await expectNothingWider(tools);
		// The navigation stays: the window has nothing to scroll.
		const [scroll, client] = await page.evaluate(() => [
			document.documentElement.scrollHeight,
			document.documentElement.clientHeight
		]);
		expect(scroll).toBe(client);
		const [inside, shown] = await page
			.locator('#mail-list')
			.evaluate((list) => [list.scrollHeight, list.clientHeight]);
		expect(inside).toBeGreaterThan(shown);
	}
	await page.setViewportSize({ width: 899, height: 740 });
	await page.getByRole('separator').waitFor({ state: 'detached' });
	await expectNothingWider(tools);
	expect(await violations()).toEqual([]);
});

eachBrowser('the separator follows the pointer, and its width is kept', async (tools) => {
	const { page, expect, violations } = tools;
	await open(page, '/inbox', 1100);
	const separator = page.getByRole('separator', { name: 'Width of the list' });
	const listWidth = async () => (await page.locator('#mail-list').boundingBox())!.width;
	const drag = async (to: number) => {
		const box = (await separator.boundingBox())!;
		await page.mouse.move(box.x + box.width / 2, 400);
		await page.mouse.down();
		await page.mouse.move(to, 400, { steps: 5 });
		await page.mouse.up();
	};
	const start = (await separator.boundingBox())!;
	await drag(start.x + start.width / 2 + 80);
	expect(await listWidth()).toBe(490);
	// Released: the pointer moves nothing any more.
	await page.mouse.move(700, 400);
	expect(await listWidth()).toBe(490);
	await drag(1000);
	expect(await listWidth()).toBe(550);
	await drag(50);
	expect(await listWidth()).toBe(320);
	await page.reload();
	await page.getByRole('feed').waitFor();
	expect(await listWidth()).toBe(320);
	await separator.dblclick();
	expect(await listWidth()).toBe(410);
	expect(await violations()).toEqual([]);
});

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

import { eachBrowser } from './browsers';
import { expectNothingWider } from './layout';
import { serve } from './serve';

for (const width of [320, 1100]) {
	eachBrowser(`always accepting the sender of a mail, at ${width} px`, async (tools) => {
		const { page, expect, violations } = tools;
		const own = await serve('build', { junk: true });
		const entry = page.getByRole('menuitem', { name: 'Always accept the sender' });
		const choose = async () => {
			await page.getByRole('button', { name: 'More actions' }).click();
			await entry.waitFor();
			// No tooltip over what comes next.
			await page.mouse.move(0, 0);
		};
		try {
			await page.addInitScript(() => {
				localStorage.setItem('unified-mailbox.token', 'invented-token');
			});
			await page.setViewportSize({ width, height: 740 });

			// It looks like phishing: its sender may be a lie.
			await page.goto(`${own.url}/inbox?in=junk&mail=488`);
			await choose();
			expect(await entry.getAttribute('aria-disabled')).toBe('true');

			await page.goto(`${own.url}/inbox?in=junk&mail=490`);
			await choose();
			await entry.click();
			const dialog = page.getByRole('dialog', {
				name: 'Always accept @librairie-des-tilleuls.example?'
			});
			await dialog.getByText(/This mail and 1 other will go from the junk/).waitFor();
			await expectNothingWider(tools);
			// The text twice as large.
			await page.evaluate(() => (document.documentElement.style.fontSize = '200%'));
			await expectNothingWider(tools);
			if (width === 320) {
				const more = page.getByRole('button', { name: 'More actions', includeHidden: true });
				expect((await more.boundingBox())!.width).toBeGreaterThanOrEqual(44);
			}
			await page.evaluate(() => (document.documentElement.style.fontSize = ''));
			// Refused once: it says so, and it can be asked again.
			const url = '**/api/v1/mails/490/trust-sender';
			await page.route(url, (route) =>
				route.request().method() === 'POST' ? route.fulfill({ status: 503 }) : route.continue()
			);
			await dialog.getByRole('button', { name: 'Always accept' }).click();
			await page.getByText('The sender could not be accepted. Try again.').waitFor();
			await page.unroute(url);
			await choose();
			await entry.click();
			await dialog.getByRole('button', { name: 'Always accept' }).click();
			const said = page.getByText(/2 mails moved to the inbox\./);
			await said.waitFor();
			await expectNothingWider(tools);
			// A long domain wraps in the message too.
			await page.evaluate(() => (document.documentElement.style.fontSize = '200%'));
			const { x, width: wide } = (await said.boundingBox())!;
			expect(x + wide).toBeLessThanOrEqual(width);
			expect(await said.evaluate((text) => text.scrollWidth - text.clientWidth)).toBe(0);

			await page.goto(`${own.url}/inbox?in=junk`);
			await page.getByRole('article').first().waitFor();
			const left = page.getByRole('article').filter({ hasText: /Librairie des Tilleuls/ });
			expect(await left.count()).toBe(1);

			// Accepted already, and nothing left to move.
			await page.goto(`${own.url}/inbox?mail=490`);
			await choose();
			await entry.click();
			await page.getByText(/is already accepted, and no mail is to come back\./).waitFor();
			expect(await violations()).toEqual([]);
		} finally {
			await own.close();
		}
	});
}

eachBrowser('undoing it takes back the mails and the sender', async ({ page, expect }) => {
	const own = await serve('build', { junk: true });
	try {
		await page.addInitScript(() => {
			localStorage.setItem('unified-mailbox.token', 'invented-token');
		});
		await page.goto(`${own.url}/inbox?in=junk&mail=490`);
		const accept = async () => {
			await page.getByRole('button', { name: 'More actions' }).click();
			await page.getByRole('menuitem', { name: 'Always accept the sender' }).click();
			await page.getByText(/^Its verified mails will no longer be taken for spam\./).waitFor();
		};
		await accept();
		await page.getByRole('button', { name: 'Always accept' }).click();
		await page.getByRole('button', { name: 'Undo' }).click();
		await page.getByText('Action undone.').waitFor();
		const left = page.getByRole('article').filter({ hasText: /Librairie des Tilleuls/ });
		await left.nth(2).waitFor();
		expect(await left.count()).toBe(3);
		// As before: it asks the same question again.
		await page.goto(`${own.url}/inbox?in=junk&mail=490`);
		await accept();
	} finally {
		await own.close();
	}
});

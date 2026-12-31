import { eachBrowser } from './browsers';
import { expectNothingWider } from './layout';
import { serve } from './serve';

for (const width of [360, 1100]) {
	eachBrowser(`reading a conversation and coming back, at ${width} px`, async (tools) => {
		const { page, expect, violations } = tools;
		const own = await serve('build', { thread: true });
		try {
			await page.addInitScript(() => {
				localStorage.setItem('unified-mailbox.token', 'invented-token');
			});
			await page.setViewportSize({ width, height: 740 });
			await page.goto(`${own.url}/inbox`);
			await page
				.getByRole('article')
				.nth(1)
				.click({ position: { x: 150, y: 20 } });
			await page.waitForURL('**/inbox?mail=999');

			// The facts lead to the mails, below the open one and in sight.
			await page.getByRole('button', { name: 'See the 4 mails' }).click();
			const title = page.getByRole('heading', { name: 'Conversation, 4 mails' });
			await expect.poll(() => title.evaluate((one) => one === document.activeElement)).toBe(true);
			const list = page.getByRole('list', { name: 'Conversation, 4 mails' });
			await expectNothingWider(tools);
			const button = await list.getByRole('button').first().boundingBox();
			expect(button!.height).toBeGreaterThanOrEqual(44);

			await list.getByRole('button', { name: /^You/ }).click();
			await page.waitForURL('**/inbox?mail=441');
			await list.getByRole('button', { name: /Archive/ }).click();
			await page.waitForURL('**/inbox?mail=440');
			await page.goBack();
			await page.waitForURL('**/inbox?mail=441');
			await list.getByRole('button', { name: /Archive/ }).waitFor();

			// Closing leaves every mail opened from the conversation.
			await page.keyboard.press('Escape');
			await page.waitForURL('**/inbox');
			await page.getByRole('feed').waitFor();
			await page.goForward();
			await page.waitForURL('**/inbox?mail=999');
			expect(await violations()).toEqual([]);
		} finally {
			await own.close();
		}
	});
}

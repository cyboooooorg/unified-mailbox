import { eachBrowser } from './browsers';
import { expectNothingWider } from './layout';
import { serve } from './serve';

for (const width of [360, 1100]) {
	eachBrowser(`settling from Home, the list and the open mail, at ${width} px`, async (tools) => {
		const { page, expect, violations } = tools;
		const own = await serve('build', { followed: true });
		try {
			await page.addInitScript(() => {
				localStorage.setItem('unified-mailbox.token', 'invented-token');
			});
			await page.setViewportSize({ width, height: 740 });
			await page.goto(own.url);
			const reply = page.getByRole('region', { name: 'To reply' });
			await reply.getByRole('link', { name: '7 mails' }).waitFor();
			await expectNothingWider(tools);
			const button = await reply.getByRole('button').first().boundingBox();
			// For a finger; a mouse needs less.
			const least = width < 600 ? 44 : 32;
			expect(Math.min(button!.width, button!.height)).toBeGreaterThanOrEqual(least);

			// The server settles it, and the numbers follow.
			await reply.getByRole('button', { name: 'Handled' }).first().click();
			await reply.getByRole('link', { name: '6 mails' }).click();
			await page.waitForURL('**/inbox?is=to_reply');
			await page.getByText('6 mails', { exact: true }).waitFor();

			const rows = page.getByRole('article');
			await rows.first().click({ position: { x: 150, y: 20 } });
			await page.getByText('This mail waits for your reply.').waitFor();
			await expectNothingWider(tools);
			await page.getByRole('button', { name: 'Handled' }).click();
			await page.getByText('This mail waits for your reply.').waitFor({ state: 'detached' });
			await page.getByRole('button', { name: 'Undo' }).click();
			await page.getByText('This mail waits for your reply.').waitFor();

			await page.goto(`${own.url}/inbox`);
			const field = page.getByRole('searchbox');
			await field.fill('is:waiting');
			await field.press('Enter');
			await page.waitForURL('**/inbox?in=everywhere&is=waiting');
			await page.getByText('2 mails', { exact: true }).waitFor();
			await expectNothingWider(tools);
			expect(await violations()).toEqual([]);
		} finally {
			await own.close();
		}
	});
}

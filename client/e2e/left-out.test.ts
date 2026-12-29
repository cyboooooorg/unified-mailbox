import type { Page } from 'playwright';
import { eachBrowser } from './browsers';
import { serve } from './serve';
import { expectNothingWider } from './layout';

/** What the link of the seven days says, and the filter it opens. */
const week = (page: Page) => page.locator('main p[role="status"] a');

for (const width of [360, 1100]) {
	eachBrowser(`leaving a mail out of the statistics, at ${width} px`, async (tools) => {
		const { page, expect, violations } = tools;
		const own = await serve('build');
		try {
			await page.addInitScript(() => {
				localStorage.setItem('unified-mailbox.token', 'invented-token');
			});
			await page.setViewportSize({ width, height: 740 });
			await page.goto(`${own.url}/statistics`);
			await week(page).waitFor();
			const all = parseInt(await week(page).innerText());
			expect(await page.getByRole('checkbox').count()).toBe(0);

			await page.goto(`${own.url}/inbox?mail=1000`);
			await page.getByRole('button', { name: 'More actions' }).click();
			await page.getByRole('menuitem', { name: 'Leave out of statistics' }).click();
			await page.getByRole('definition').getByText('Left out of the statistics.').waitFor();
			await expectNothingWider(tools);
			// Only after the answer: leaving the page would drop the request.
			await page.waitForFunction(async () => {
				const init = { headers: { authorization: 'Bearer invented-token' } };
				const answer = await fetch('/api/v1/mails?left_out=true', init);
				return ((await answer.json()) as { total: number }).total === 1;
			});

			await page.goto(`${own.url}/statistics`);
			const include = page.getByRole('checkbox', { name: 'Include the mail left out' });
			await include.waitFor();
			await page.getByText(`${all - 1} mails`, { exact: true }).waitFor();
			await expectNothingWider(tools);
			await page.getByText('Include the mail left out').click();
			await page.getByText(`${all} mails`, { exact: true }).waitFor();
			await page.getByText('Include the mail left out').click();
			await week(page)
				.filter({ hasText: `${all - 1} mails` })
				.click();
			await page.waitForURL('**/inbox?*statistics=counted*');
			await page.getByText(`${all - 1} mails`, { exact: true }).waitFor();

			await page.goto(`${own.url}/inbox?statistics=left-out`);
			await page
				.getByRole('button', { name: 'Remove the filter Left out of statistics' })
				.waitFor();
			await page.getByRole('button', { name: 'Select', exact: true }).click();
			const row = page.getByRole('article');
			await row.first().click({ position: { x: 150, y: 20 } });
			await page.getByRole('button', { name: 'More actions' }).click();
			await page.getByRole('menuitem', { name: 'Count in statistics' }).click();
			await row.first().waitFor({ state: 'detached' });
			await page.getByRole('button', { name: 'Undo' }).click();
			await row.first().waitFor();
			expect(await row.count()).toBe(1);
			expect(await violations()).toEqual([]);
		} finally {
			await own.close();
		}
	});
}

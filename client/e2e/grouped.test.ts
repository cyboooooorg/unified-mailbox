import { eachBrowser } from './browsers';
import { expectNothingWider } from './layout';
import { serve } from './serve';

for (const width of [360, 1100]) {
	eachBrowser(`the list grouped by conversation, at ${width} px`, async (tools) => {
		const { page, expect, violations } = tools;
		const own = await serve('build', { thread: 'inbox' });
		try {
			await page.addInitScript(() => {
				localStorage.setItem('unified-mailbox.token', 'invented-token');
			});
			await page.setViewportSize({ width, height: 740 });
			await page.goto(`${own.url}/inbox`);
			await page.getByText('53 mails', { exact: true }).waitFor();

			const group = page.getByRole('button', { name: 'Group by conversation' });
			await group.click();
			await page.getByText('52 conversations', { exact: true }).waitFor();
			// Away from the button: its tooltip would lie over the rows.
			await page.mouse.move(0, 0);
			const row = page.getByRole('article').nth(1);
			await expect.poll(() => row.textContent()).toContain('4 mails in the conversation');
			expect(await row.textContent()).toContain('You');
			await expectNothingWider(tools);
			// To the touch, whatever the button shows.
			if (width === 360) {
				const box = (await group.boundingBox())!;
				expect(Math.min(box.width, box.height)).toBeGreaterThanOrEqual(44);
			}

			// It holds after a reload.
			await page.reload();
			await page.getByText('52 conversations', { exact: true }).waitFor();
			expect(await group.getAttribute('aria-pressed')).toBe('true');

			// Both mails of the inbox leave with the row, and come back.
			await page.getByRole('button', { name: 'Select', exact: true }).click();
			await row.getByRole('checkbox').click();
			await page
				.getByRole('toolbar')
				.getByRole('button', { name: /^Archive/ })
				.click();
			await page.getByText('2 mails archived.').waitFor();
			await page.getByText('51 conversations', { exact: true }).waitFor();
			await page.getByRole('button', { name: 'Undo' }).click();
			await page.getByText('52 conversations', { exact: true }).waitFor();
			expect(await violations()).toEqual([]);
		} finally {
			await own.close();
		}
	});
}

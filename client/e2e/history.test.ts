import type { Page } from 'playwright';
import { eachBrowser } from './browsers';
import { expectNothingWider } from './layout';
import { serve } from './serve';

async function open(page: Page, url: string, width: number, language = 'en') {
	await page.addInitScript((locale) => {
		localStorage.setItem('unified-mailbox.token', 'invented-token');
		localStorage.setItem('PARAGLIDE_LOCALE', locale);
	}, language);
	await page.setViewportSize({ width, height: 740 });
	await page.goto(`${url}/settings#accounts`);
}

eachBrowser('the history of an account is imported, to its end', async (tools) => {
	const { page, violations, expect } = tools;
	const own = await serve('build');
	try {
		await open(page, own.url, 1100);
		const row = page.getByRole('group', { name: 'ann@example.com' });
		const box = row.getByRole('checkbox', { name: 'Import the history' });
		await box.check();
		await row.getByText('Importing…').waitFor();
		own.sync.read(1200, 8431);
		await row.getByText('Importing: 1,200 of 8,431').waitFor();
		// Left and found again.
		await page.reload();
		await row.getByText('Importing: 1,200 of 8,431').waitFor();
		own.sync.imported(8400, 'mails_failed');
		await row.getByText(/^8,400 mails imported\. Next pass: /).waitFor();
		await row.getByText('Some mails could not be imported.').waitFor();
		await box.uncheck();
		await row.getByText('8,400 mails imported.', { exact: true }).waitFor();
		await page.reload();
		await row.getByText('8,400 mails imported.', { exact: true }).waitFor();
		expect(await box.isChecked()).toBe(false);
		expect(await violations()).toEqual([]);
	} finally {
		await own.close();
	}
});

eachBrowser('the import fits in 320 px in French, and twice as large', async (tools) => {
	const { page, expect } = tools;
	const own = await serve('build');
	try {
		await open(page, own.url, 320, 'fr');
		const row = page.getByRole('group', { name: 'ann@example.com' });
		const box = row.getByRole('checkbox', { name: "Importer l'historique" });
		await box.check();
		own.sync.read(12000, 84310);
		await row.getByText(/Import en cours : 12/).waitFor();
		await expectNothingWider(tools);
		const label = await row.locator('label').boundingBox();
		expect(label!.height).toBeGreaterThanOrEqual(44);
		own.sync.imported(84000, 'listing_cut');
		await row.getByText(/Prochain passage/).waitFor();
		await expectNothingWider(tools);
		await page.evaluate(() => {
			document.documentElement.style.fontSize = '200%';
		});
		await expectNothingWider(tools);
	} finally {
		await own.close();
	}
});

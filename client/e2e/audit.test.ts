import { eachBrowser, type Tools } from './browsers';
import { expectNothingWider } from './layout';
import { serve } from './serve';

async function journey({ page, expect, violations }: Tools, width: number) {
	const app = await serve('build');
	try {
		await page.addInitScript(() => {
			localStorage.setItem('unified-mailbox.token', 'invented-token');
			localStorage.setItem('PARAGLIDE_LOCALE', 'en');
		});
		await page.setViewportSize({ width, height: 740 });
		await page.goto(`${app.url}/settings`);
		await page.getByRole('link', { name: 'See the audit log' }).click();
		await page.waitForURL('**/settings/audit');
		const row = page.getByRole('button', { name: /changed the tag/ });
		await row.click();
		await page.getByText('Green', { exact: true }).waitFor();
		await expectNothingWider({ page, expect });

		await page.getByRole('radio', { name: 'Claude', exact: true }).click();
		await page.waitForURL('**/settings/audit?who=claude');
		await page.getByRole('button', { name: /sorted/ }).click();
		await page.getByText('Claude Code', { exact: true }).waitFor();
		await expectNothingWider({ page, expect });

		await page.getByRole('button', { name: 'Filters', exact: true }).click();
		await page.getByRole('dialog', { name: 'Filters' }).waitFor();
		await expectNothingWider({ page, expect });
		await page.keyboard.press('Escape');

		await page.getByRole('main').getByRole('link', { name: 'Settings' }).click();
		await page.waitForURL('**/settings');
		await page.getByRole('heading', { name: 'Audit log' }).waitFor();
		expect(await violations()).toEqual([]);
	} finally {
		await app.close();
	}
}

async function mailHistory({ page, expect, violations }: Tools, width: number) {
	const app = await serve('build');
	try {
		await page.addInitScript(() => {
			localStorage.setItem('unified-mailbox.token', 'invented-token');
			localStorage.setItem('PARAGLIDE_LOCALE', 'en');
		});
		await page.setViewportSize({ width, height: 740 });
		await page.goto(`${app.url}/inbox?mail=1000`);
		await page.getByRole('button', { name: 'More actions' }).click();
		await page.getByRole('menuitem', { name: 'See the history' }).click();
		const dialog = page.getByRole('dialog', { name: 'History of this mail' });
		await dialog.getByRole('button', { name: /locked this mail/ }).waitFor();
		expect(await dialog.getByRole('listitem').count()).toBe(2);
		await dialog.getByRole('button', { name: /sorted this mail/ }).click();
		await dialog.getByText('Claude Code', { exact: true }).waitFor();
		await expectNothingWider({ page, expect });
		await dialog.getByRole('button', { name: 'Close' }).click();
		await dialog.waitFor({ state: 'detached' });
		expect(new URL(page.url()).search).toBe('?mail=1000');
		expect(await violations()).toEqual([]);
	} finally {
		await app.close();
	}
}

for (const width of [360, 1100]) {
	for (const colorScheme of ['light', 'dark'] as const) {
		eachBrowser(
			`from Settings to the audit log and back, at ${width} px, ${colorScheme}`,
			(tools) => journey(tools, width),
			{ colorScheme }
		);
		eachBrowser(
			`the history of a mail from its menu, at ${width} px, ${colorScheme}`,
			(tools) => mailHistory(tools, width),
			{ colorScheme }
		);
	}
}

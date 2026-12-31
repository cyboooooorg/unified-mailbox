import type { Page } from 'playwright';
import { eachBrowser, type Tools } from './browsers';
import { expectNothingWider } from './layout';
import { serve } from './serve';

/** A server of its own for each test: they edit its devices. */
async function withSettings(
	{ page }: Tools,
	width: number,
	run: (url: string) => Promise<void>,
	language = 'en'
) {
	const app = await serve('build');
	try {
		await page.addInitScript((locale) => {
			// Once: revoking the current device clears the token, and a reload must not put it back.
			if (sessionStorage.getItem('seeded')) return;
			sessionStorage.setItem('seeded', 'yes');
			localStorage.setItem('unified-mailbox.token', 'invented-token');
			localStorage.setItem('PARAGLIDE_LOCALE', locale);
		}, language);
		await page.setViewportSize({ width, height: 740 });
		await page.goto(`${app.url}/settings`);
		await run(app.url);
	} finally {
		await app.close();
	}
}

const row = (page: Page, name: string) => page.getByRole('listitem').filter({ hasText: name });
const press = (page: Page, name: string) => page.getByRole('button', { name, exact: true }).click();

for (const width of [360, 1100]) {
	eachBrowser(`another device is revoked at ${width} px`, async (tools) => {
		const { page, expect, violations } = tools;
		await withSettings(tools, width, async () => {
			await row(page, 'Phone').waitFor();
			expect(await row(page, 'Office computer').innerText()).toContain('This device');
			await expectNothingWider(tools);
			await press(page, 'Revoke \u2068Phone\u2069');
			const dialog = page.getByRole('dialog');
			await dialog.waitFor();
			await expectNothingWider(tools);
			await dialog.getByRole('button', { name: 'Revoke', exact: true }).click();
			await page.getByText('Phone\u2069 was revoked.').waitFor();
			await expect.poll(() => row(page, 'Never seen').count()).toBe(0);
			await row(page, 'Office computer').waitFor();
			expect(await violations()).toEqual([]);
		});
	});

	eachBrowser(`a device pairs with a code shown here, at ${width} px`, async (tools) => {
		const { page, expect, violations } = tools;
		await withSettings(tools, width, async (url) => {
			await press(page, 'Pair a device');
			const dialog = page.getByRole('dialog');
			const code = await dialog.getByText(/^[A-Z0-9]{4}-[A-Z0-9]{4}$/).innerText();
			expect(await dialog.innerText()).toContain(url);
			await expectNothingWider(tools);
			// The other device.
			const answer = await fetch(`${url}/api/v1/pairing`, {
				method: 'POST',
				headers: { 'content-type': 'application/json' },
				body: JSON.stringify({ code, name: 'Kitchen tablet' })
			});
			expect(answer.status).toBe(201);
			await page.getByText('Kitchen tablet\u2069 was paired.').waitFor();
			await expect.poll(() => dialog.count()).toBe(0);
			await row(page, 'Kitchen tablet').waitFor();
			await expectNothingWider(tools);
			expect(await violations()).toEqual([]);
		});
	});

	eachBrowser(`revoking this device leads to pairing, at ${width} px`, async (tools) => {
		const { page, expect, violations } = tools;
		await withSettings(tools, width, async () => {
			await press(page, 'Revoke \u2068Office computer\u2069');
			const dialog = page.getByRole('dialog');
			await dialog.getByRole('button', { name: 'Revoke', exact: true }).click();
			await page.waitForURL('**/pair');
			await page.getByRole('heading', { name: 'Pair this device' }).waitFor();
			expect(await page.evaluate(() => localStorage.getItem('unified-mailbox.token'))).toBeNull();
			await expectNothingWider(tools);
			expect(await violations()).toEqual([]);
		});
	});
}

eachBrowser('the dialogs fit a small phone, in French and twice as large', async (tools) => {
	const { page, expect } = tools;
	await withSettings(
		tools,
		360,
		async () => {
			await row(page, 'Phone').waitFor();
			await page.evaluate(() => {
				document.documentElement.style.fontSize = '200%';
			});
			await expectNothingWider(tools);
			await press(page, 'Associer un appareil');
			const dialog = page.getByRole('dialog');
			await dialog.getByText(/^ABCD-/).waitFor();
			await expectNothingWider(tools);
			await press(page, 'Fermer');
			await press(page, 'Révoquer \u2068Office computer\u2069');
			await dialog.waitFor();
			await expectNothingWider(tools);
			expect(await dialog.getByRole('button').count()).toBe(2);
		},
		'fr'
	);
});

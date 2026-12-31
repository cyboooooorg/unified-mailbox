import { eachBrowser } from './browsers';
import { expectNothingWider } from './layout';
import { serve } from './serve';

for (const width of [360, 1100]) {
	eachBrowser(`from simulation to active and back, at ${width} px`, async (tools) => {
		const { page, expect, violations } = tools;
		const own = await serve('build', { mode: 'dry_run' });
		try {
			await page.addInitScript(() => {
				localStorage.setItem('unified-mailbox.token', 'invented-token');
			});
			await page.setViewportSize({ width, height: 740 });
			const badge = page.getByRole('link', { name: 'Simulation: see the setting' });

			// An open mail too.
			await page.goto(`${own.url}/inbox`);
			await page
				.getByRole('article')
				.first()
				.click({ position: { x: 150, y: 20 } });
			await page.locator('#open-subject').waitFor();
			await badge.waitFor();
			expect((await badge.boundingBox())!.y).toBeLessThan(60);
			if (width < 600) {
				// The mail fills what is left under the strip: a short one does not scroll.
				const least = await page
					.locator('section:has(#open-subject)')
					.evaluate((one) => getComputedStyle(one).minHeight);
				expect(parseFloat(least) + (await badge.boundingBox())!.height).toBe(740);
			}
			await expectNothingWider(tools);

			// The accounts, above the section, come late: they would push it away.
			await page.route('**/api/v1/accounts', async (route) => {
				await new Promise((resolve) => setTimeout(resolve, 500));
				await route.continue();
			});
			await badge.click();
			await page.waitForURL('**/settings#sorting');
			const section = page.locator('#sorting');
			await page.getByText('ann@example.com', { exact: false }).first().waitFor();
			await expect
				.poll(() => section.evaluate((one) => Math.abs(one.getBoundingClientRect().top)))
				.toBeLessThan(80);

			const simulation = page.getByRole('radio', { name: 'Simulation' });
			const active = page.getByRole('radio', { name: 'Active', exact: true });
			await active.click();
			await page.getByRole('dialog', { name: 'Switch to the active mode?' }).waitFor();
			await expectNothingWider(tools);
			await page.getByRole('button', { name: 'Cancel' }).click();
			await expect.poll(() => simulation.isChecked()).toBe(true);
			await active.click();
			await page.getByRole('button', { name: 'Switch to active' }).click();
			await badge.waitFor({ state: 'detached' });
			expect(await active.isChecked()).toBe(true);

			// Another device changes it: this one follows.
			await fetch(`${own.url}/api/v1/settings/mode`, {
				method: 'PUT',
				body: JSON.stringify({ mode: 'dry_run' })
			});
			await badge.waitFor();
			await expect.poll(() => simulation.isChecked()).toBe(true);
			expect(await violations()).toEqual([]);
		} finally {
			await own.close();
		}
	});
}

for (const [width, size] of [
	[360, '200%'],
	[600, '100%'],
	[700, '200%']
] as const) {
	eachBrowser(`the badge fits ${width} px in French, text at ${size}`, async (tools) => {
		const { page } = tools;
		const own = await serve('build', { mode: 'dry_run' });
		try {
			await page.addInitScript(() => {
				localStorage.setItem('unified-mailbox.token', 'invented-token');
				localStorage.setItem('PARAGLIDE_LOCALE', 'fr');
			});
			await page.setViewportSize({ width, height: 740 });
			await page.goto(`${own.url}/settings`);
			await page.getByRole('link', { name: 'Simulation : voir le réglage' }).waitFor();
			await page.getByText('Office computer').waitFor();
			await page.evaluate((value) => {
				document.documentElement.style.fontSize = value;
			}, size);
			await expectNothingWider(tools);
		} finally {
			await own.close();
		}
	});
}

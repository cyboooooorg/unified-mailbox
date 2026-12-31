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
	await page.goto(url);
}

eachBrowser('the warning of a pause leads to where it ends', async (tools) => {
	const { page, violations, expect } = tools;
	const own = await serve('build');
	try {
		await open(page, `${own.url}/settings`, 360);
		const section = page.locator('#sync');
		await section.getByText(/^Next reading at/).waitFor();
		await section.getByRole('button', { name: 'Pause' }).click();
		await section.getByText(/one-time codes no longer come in/).waitFor();
		await page.goto(own.url);
		// The accounts, above the section, come late: they would push it away.
		await page.route('**/api/v1/accounts', async (route) => {
			await new Promise((resolve) => setTimeout(resolve, 500));
			await route.continue();
		});
		await page.getByRole('link', { name: 'The sync is paused.' }).click();
		await page.waitForURL('**/settings#sync');
		await page.getByText('ann@example.com').first().waitFor();
		await expect
			.poll(() => section.evaluate((one) => Math.abs(one.getBoundingClientRect().top)))
			.toBeLessThan(80);
		await section.getByRole('button', { name: 'Resume' }).click();
		await section.getByText(/^Next reading at/).waitFor();
		await page.goto(own.url);
		await page.getByRole('heading', { level: 1 }).waitFor();
		expect(await page.getByText('The sync is paused.').count()).toBe(0);
		expect(await violations()).toEqual([]);
	} finally {
		await own.close();
	}
});

eachBrowser('missing mails are confirmed, and the resync followed to its result', async (tools) => {
	const { page, violations, expect } = tools;
	const own = await serve('build', { suspended: true });
	try {
		await open(page, own.url, 1100);
		await page.getByRole('link', { name: /^Many mails are gone from ann@example.com/ }).click();
		const section = page.locator('#sync');
		await section.getByText(/240 mails out of 1,100 are gone/).waitFor();
		await section.getByRole('button', { name: 'Check…' }).click();
		const dialog = page.getByRole('dialog', { name: 'Forget the missing mails?' });
		await dialog.getByText('ann@example.com: 240 of 1,100').waitFor();
		await dialog.getByRole('button', { name: 'Forget them' }).click();
		await section.getByText(/you confirmed the missing mails/).waitFor();
		await section.getByText('Reading the mailboxes again…').waitFor();
		own.sync.step();
		await section.getByText('Accounts done: 1 of 3').waitFor();
		// Left and found again.
		await page.reload();
		await section.getByText('Accounts done: 1 of 3').waitFor();
		own.sync.end({ gone: 240, prune_waiting: 240 }, 1);
		await section.getByText(/240 to come/).waitFor();
		await section.getByText('1 account could not be resynced.').waitFor();
		await section.getByText(/you confirmed the missing mails/).waitFor({ state: 'detached' });
		await page.reload();
		await section.getByText(/240 to come/).waitFor();
		expect(await violations()).toEqual([]);
	} finally {
		await own.close();
	}
});

/** What a resync that did everything shows. */
const EVERYTHING = {
	new: 1200,
	moved: 34,
	read: 56,
	gone: 7,
	back: 1,
	classified: 18,
	adopted: 3,
	labeled: 21,
	relabeled: 4,
	pruned: 240,
	prune_waiting: 12,
	inventory_cut: 1,
	unclassified: 2
};

for (const width of [320, 1100]) {
	eachBrowser(`the section fits in ${width} px in French, and twice as large`, async (tools) => {
		const { page, expect } = tools;
		const own = await serve('build', { suspended: true });
		try {
			await open(page, `${own.url}/settings`, width, 'fr');
			const section = page.locator('#sync');
			await section.getByRole('button', { name: 'Resynchroniser…' }).click();
			const dialog = page.getByRole('dialog', { name: /Resynchroniser toutes les boîtes/ });
			await dialog.waitFor();
			await expectNothingWider(tools);
			await dialog.getByRole('button', { name: 'Resynchroniser', exact: true }).click();
			await section.getByText(/Nouvelle lecture des boîtes/).waitFor();
			own.sync.end(EVERYTHING);
			await section.getByText('240 mails disparus', { exact: false }).last().waitFor();
			await expectNothingWider(tools);
			if (width === 320) {
				const low = await section.getByRole('button').evaluateAll((buttons) =>
					buttons
						.map((button) => {
							button.scrollIntoView({ block: 'center' });
							const { left, top, width, height } = button.getBoundingClientRect();
							const hit = (y: number) =>
								button.contains(document.elementFromPoint(left + width / 2, top + height / 2 + y));
							return hit(-21) && hit(21) ? '' : button.textContent;
						})
						.filter(Boolean)
				);
				expect(low).toEqual([]);
			}
			await page.evaluate(() => {
				document.documentElement.style.fontSize = '200%';
			});
			await expectNothingWider(tools);
			await section.getByRole('button', { name: 'Vérifier…' }).click();
			await page.getByRole('dialog', { name: /Oublier les mails disparus/ }).waitFor();
			await expectNothingWider(tools);
		} finally {
			await own.close();
		}
	});
}

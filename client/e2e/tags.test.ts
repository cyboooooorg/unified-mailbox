import type { Page } from 'playwright';
import { eachBrowser, type Tools } from './browsers';
import { expectNothingWider } from './layout';
import { serve } from './serve';

type App = Awaited<ReturnType<typeof serve>>;

/** A server of its own for each test: they edit its tags. */
async function withApp(
	{ page }: Tools,
	path: string,
	width: number,
	run: (app: App) => Promise<void>
) {
	const app = await serve('build');
	try {
		await page.addInitScript(() => {
			localStorage.setItem('unified-mailbox.token', 'invented-token');
		});
		await page.setViewportSize({ width, height: 740 });
		await page.goto(`${app.url}${path}`);
		await run(app);
	} finally {
		await app.close();
	}
}

const rows = (page: Page) => page.locator('#tags li a');
const row = (page: Page, name: string) =>
	rows(page).filter({ has: page.locator('strong', { hasText: new RegExp(`^${name}`) }) });
const field = (page: Page, label: string) => page.getByLabel(label, { exact: true });
const press = (page: Page, name: string) => page.getByRole('button', { name, exact: true }).click();
const path = (page: Page) => new URL(page.url()).pathname + new URL(page.url()).hash;
const top = (page: Page) =>
	page.locator('#tags').evaluate((element) => element.getBoundingClientRect().top);

eachBrowser('a tag is created, then edited, on a phone', async (tools) => {
	const { page, expect, violations } = tools;
	await withApp(tools, '/settings', 360, async () => {
		// The accounts, above the tags, come late: they would push the section away.
		await page.route('**/api/v1/accounts', async (route) => {
			await new Promise((resolve) => setTimeout(resolve, 800));
			await route.continue();
		});
		await page.reload();
		await rows(page).first().waitFor();
		expect(await rows(page).count()).toBe(8);
		await expectNothingWider(tools);
		await press(page, 'New tag');
		await field(page, 'Name').fill('Voyages');
		await field(page, 'Description').fill('Tickets and bookings for invented journeys.');
		await page.getByRole('radio', { name: 'Other', exact: true }).check();
		await field(page, 'Choose the colour').fill('#123456');
		await expectNothingWider(tools);
		await press(page, 'Create');
		await row(page, 'Voyages').waitFor();
		expect(path(page)).toBe('/settings#tags');
		// Back at the section, not at the top of Settings, once all above has loaded.
		await page.getByText('ann@example.com', { exact: false }).first().waitFor();
		await expect.poll(() => top(page).then(Math.abs)).toBeLessThan(80);
		expect(
			await row(page, 'Voyages')
				.locator('.dot')
				.evaluate((element) => getComputedStyle(element).backgroundColor)
		).toBe('rgb(18, 52, 86)');

		await row(page, 'Voyages').click();
		await field(page, 'Name').waitFor();
		await expectNothingWider(tools);
		await field(page, 'Name').fill('Invented journeys with a rather long name');
		await press(page, 'Save');
		await row(page, 'Invented journeys').waitFor();
		await page.getByText('ann@example.com', { exact: false }).first().waitFor();
		await expect.poll(() => top(page).then(Math.abs)).toBeLessThan(80);
		await expectNothingWider(tools);
		expect(await violations()).toEqual([]);
	});
});

eachBrowser('a tag is deleted, its mails moved to another', async (tools) => {
	const { page, expect, violations } = tools;
	await withApp(tools, '/settings', 360, async () => {
		const count = async (name: string) =>
			Number(/(\d+) mails?/.exec(await row(page, name).innerText())![1]);
		await row(page, 'Newsletters').waitFor();
		const [moved, before] = [await count('Newsletters'), await count('Work')];
		expect(moved).toBeGreaterThan(1);
		await row(page, 'Newsletters').click();
		await page.getByRole('link', { name: `See its ${moved} mails` }).waitFor();
		await press(page, 'Delete…');
		const dialog = page.getByRole('dialog');
		await dialog.getByLabel(`Its ${moved} mails go to`).selectOption('work');
		await expectNothingWider(tools);
		await dialog.getByRole('button', { name: 'Delete', exact: true }).click();
		await page.getByText(/was deleted/).waitFor();
		await rows(page).first().waitFor();
		expect(path(page)).toBe('/settings#tags');
		await expect.poll(() => row(page, 'Newsletters').count()).toBe(0);
		expect(await count('Work')).toBe(before + moved);

		// Without a tag to go to.
		await row(page, 'Work').click();
		await press(page, 'Delete…');
		await dialog.getByRole('button', { name: 'Delete', exact: true }).click();
		await rows(page).first().waitFor();
		await expect.poll(() => row(page, 'Work').count()).toBe(0);
		expect(await violations()).toEqual([]);
	});
});

eachBrowser('Back leaves the page of a tag, and its mails are a link', async (tools) => {
	const { page, expect, violations } = tools;
	await withApp(tools, '/settings', 1280, async () => {
		await row(page, 'Work').click();
		await field(page, 'Name').waitFor();
		await expectNothingWider(tools);
		await page.goBack();
		await row(page, 'Work').click();
		await page.getByRole('link', { name: /See its \d+ mails/ }).click();
		await page.getByRole('feed').waitFor();
		expect(new URL(page.url()).search).toBe('?in=everywhere&tag=work&spam=shown');
		expect(await violations()).toEqual([]);
	});
});

eachBrowser('the list follows a change made elsewhere', async (tools) => {
	const { page, violations, expect } = tools;
	await withApp(tools, '/settings', 1280, async () => {
		await rows(page).first().waitFor();
		await page.evaluate(() =>
			fetch('/api/v1/tags', {
				method: 'POST',
				headers: { 'content-type': 'application/json' },
				body: JSON.stringify({ name: 'Elsewhere', description: 'Invented.' })
			})
		);
		await row(page, 'Elsewhere').waitFor();
		expect(await violations()).toEqual([]);
	});
});

eachBrowser('the pages of the tags leave no entry in the history', async (tools) => {
	const { page, expect, violations } = tools;
	await withApp(tools, '/inbox', 360, async () => {
		await page.getByRole('feed').waitFor();
		await page.getByRole('link', { name: 'Settings' }).click();
		const atSection = () => expect.poll(() => top(page).then(Math.abs)).toBeLessThan(80);
		await row(page, 'Work').click();
		await press(page, 'Cancel');
		await rows(page).first().waitFor();
		await atSection();
		await row(page, 'Personal').click();
		await press(page, 'Save');
		await page.getByText('Tag saved.').waitFor();
		await atSection();
		// The browser's own Back, from the page of a tag.
		await row(page, 'Work').click();
		await field(page, 'Name').waitFor();
		await page.goBack();
		await rows(page).first().waitFor();
		await atSection();
		// One more leaves Settings.
		await page.goBack();
		await page.getByRole('feed').waitFor();
		expect(new URL(page.url()).pathname).toBe('/inbox');
		expect(await violations()).toEqual([]);
	});
});

eachBrowser('a name the server finds taken is refused', async (tools) => {
	const { page, expect, violations } = tools;
	await withApp(tools, '/settings/tag', 360, async () => {
		await field(page, 'Name').fill('Elsewhere');
		await field(page, 'Description').fill('Invented.');
		// Taken after the page read the tags.
		await page.evaluate(() =>
			fetch('/api/v1/tags', {
				method: 'POST',
				headers: { 'content-type': 'application/json' },
				body: JSON.stringify({ name: 'elsewhere', description: 'Invented.' })
			})
		);
		await press(page, 'Create');
		await page.getByText('A tag already has this name.').waitFor();
		expect(await field(page, 'Name').inputValue()).toBe('Elsewhere');
		expect(await violations()).toEqual([]);
	});
});

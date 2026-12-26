import type { Page } from 'playwright';
import { afterAll, beforeAll } from 'vitest';
import { eachBrowser, type Tools } from './browsers';
import { serve } from './serve';

let app: Awaited<ReturnType<typeof serve>>;

beforeAll(async () => {
	app = await serve('build');
});
afterAll(() => app.close());

/** Stores an appearance as an earlier visit did. */
async function store(page: Page, appearance: Record<string, string>) {
	await page.addInitScript((value) => {
		localStorage.setItem('unified-mailbox.appearance', value);
	}, JSON.stringify(appearance));
}

/** Nothing is cut at the right, and the page does not scroll sideways. */
async function expectNothingWider({ page, expect }: Pick<Tools, 'page' | 'expect'>) {
	const wider = await page.evaluate(() =>
		[...document.querySelectorAll('body *')]
			.filter((element) => element.getBoundingClientRect().right > window.innerWidth)
			.map((element) => element.outerHTML.slice(0, 80))
	);
	expect(wider).toEqual([]);
	const [scroll, client] = await page.evaluate(() => [
		document.documentElement.scrollWidth,
		document.documentElement.clientWidth
	]);
	expect(scroll).toBe(client);
}

const mode = (page: Page) => page.evaluate(() => document.documentElement.dataset.mode);

eachBrowser('the appearance is applied without the app', async ({ page, violations, expect }) => {
	await store(page, { mode: 'dark', palette: 'ledger', density: 'airy' });
	// Neither the app nor its stylesheet: only what comes before the first paint.
	await page.route('**/_app/**', (route) => route.abort());
	await page.goto(app.url);
	const root = await page.evaluate(() => ({
		...document.documentElement.dataset,
		background: getComputedStyle(document.documentElement).backgroundColor
	}));
	expect(root).toMatchObject({ mode: 'dark', palette: 'ledger', background: 'rgb(16, 22, 20)' });
	expect(await violations()).toEqual([]);
});

eachBrowser('the same as the device follows the device', async ({ page, violations, expect }) => {
	await page.emulateMedia({ colorScheme: 'light' });
	await page.goto(app.url);
	expect(await mode(page)).toBe('light');
	await page.emulateMedia({ colorScheme: 'dark' });
	await page.waitForFunction(() => document.documentElement.dataset.mode === 'dark');
	expect(await violations()).toEqual([]);
});

eachBrowser('a chosen mode ignores the device', async ({ page, expect }) => {
	await store(page, { mode: 'light', palette: 'highlighter', density: 'airy' });
	await page.emulateMedia({ colorScheme: 'light' });
	await page.goto(app.url);
	await page.emulateMedia({ colorScheme: 'dark' });
	// The page has seen the change once its own media query says so.
	await page.waitForFunction(() => matchMedia('(prefers-color-scheme: dark)').matches);
	expect(await mode(page)).toBe('light');
});

eachBrowser(
	'everything fits a small phone, in French and twice as large',
	async ({ page, expect }) => {
		await page.addInitScript(() => {
			localStorage.setItem('unified-mailbox.token', 'invented-token');
			localStorage.setItem('PARAGLIDE_LOCALE', 'fr');
		});
		await page.setViewportSize({ width: 360, height: 740 });
		await page.goto(app.url);
		await page.getByRole('heading', { level: 1, name: 'Réglages' }).waitFor();
		await page.getByText('Office computer').waitFor();
		await page.evaluate(() => {
			document.documentElement.style.fontSize = '200%';
		});
		await expectNothingWider({ page, expect });

		// The bar stays at the bottom, and the end of the page can be read above it.
		const place = async () => (await page.getByRole('navigation').boundingBox())!;
		const before = await place();
		expect(before.y).toBeGreaterThan(370);
		expect(before.y + before.height).toBeLessThanOrEqual(740);
		await page.evaluate(() => window.scrollTo(0, document.documentElement.scrollHeight));
		const end = (await page.getByRole('main').boundingBox())!;
		expect(end.y + end.height).toBeLessThanOrEqual((await place()).y);
		expect((await place()).y).toBeLessThan(740);
	}
);

eachBrowser('pairing fits it too', async ({ page, expect }) => {
	await page.addInitScript(() => localStorage.setItem('PARAGLIDE_LOCALE', 'fr'));
	await page.setViewportSize({ width: 360, height: 740 });
	await page.goto(app.url);
	await page.getByRole('heading', { name: 'Associer cet appareil' }).waitFor();
	await page.evaluate(() => {
		document.documentElement.style.fontSize = '200%';
	});
	await expectNothingWider({ page, expect });
});

for (const width of [360, 390, 1280]) {
	eachBrowser(
		`the choices of a setting share one line at ${width} px`,
		async ({ page, expect }) => {
			await page.addInitScript(() => {
				localStorage.setItem('unified-mailbox.token', 'invented-token');
				localStorage.setItem('PARAGLIDE_LOCALE', 'fr');
			});
			await page.setViewportSize({ width, height: 800 });
			await page.goto(app.url);
			for (const name of ['Mode', 'Couleurs', 'Densité']) {
				const group = page.getByRole('group', { name });
				await group.waitFor();
				const line = (await group.boundingBox())!;
				const boxes = await group.locator('label').evaluateAll((labels) =>
					labels.map((label) => {
						const { left, right, top, width } = label.getBoundingClientRect();
						return { left, right, top, width, cut: label.scrollWidth > label.clientWidth };
					})
				);
				expect(new Set(boxes.map((box) => Math.round(box.top))).size).toBe(1);
				expect(boxes.some((box) => box.cut)).toBe(false);
				for (const box of boxes) expect(box.width).toBeCloseTo(boxes[0].width, 0);
				expect(boxes[0].left).toBeCloseTo(line.x, 0);
				expect(boxes.at(-1)!.right).toBeCloseTo(line.x + line.width, 0);
			}
		}
	);
}

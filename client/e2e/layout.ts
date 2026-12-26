import type { Tools } from './browsers';

/** Nothing is cut at the right, and the page does not scroll sideways. */
export async function expectNothingWider({ page, expect }: Pick<Tools, 'page' | 'expect'>) {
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

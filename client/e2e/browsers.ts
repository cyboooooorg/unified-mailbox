import {
	chromium,
	firefox,
	webkit,
	type Browser,
	type BrowserContextOptions,
	type Page
} from 'playwright';
import { afterAll, beforeAll, describe, it } from 'vitest';

const ENGINES = { chromium, firefox, webkit };

/** The CSP violations a page reported since it was opened, as "directive: blocked URI". */
export type Violations = () => Promise<string[]>;

/**
 * Declares the same test in Chromium, Firefox and WebKit, each with a page of
 * its own. The violations are collected in Node, so they survive a navigation.
 */
export function eachBrowser(
	name: string,
	run: (page: Page, violations: Violations) => Promise<void>,
	options: BrowserContextOptions = {}
): void {
	describe.concurrent.each(Object.entries(ENGINES))(`${name} (%s)`, (_, engine) => {
		let browser: Browser;
		beforeAll(async () => {
			browser = await engine.launch();
		});
		afterAll(() => browser.close());

		it('passes', async () => {
			const page = await browser.newPage({ locale: 'en-US', ...options });
			page.setDefaultTimeout(10_000);
			const seen: string[] = [];
			await page.exposeFunction('reportViolation', (violation: string) => {
				seen.push(violation);
			});
			await page.addInitScript(() => {
				document.addEventListener('securitypolicyviolation', (event) => {
					const { reportViolation } = window as unknown as {
						reportViolation: (violation: string) => void;
					};
					reportViolation(`${event.effectiveDirective}: ${event.blockedURI}`);
				});
			});
			await run(page, async () => {
				// Lets the events already queued in the page reach Node.
				await page.evaluate(() => new Promise((resolve) => setTimeout(resolve, 100)));
				return [...seen];
			});
		});
	});
}

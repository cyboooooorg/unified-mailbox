import type { Page } from 'playwright';
import { afterAll, beforeAll } from 'vitest';
import type { components } from '../src/lib/api/schema';
import { eachBrowser } from './browsers';
import { expectNothingWider } from './layout';
import { FINGERPRINT, serve } from './serve';

type AccountsDto = components['schemas']['AccountsDto'];

let app: Awaited<ReturnType<typeof serve>>;

beforeAll(async () => {
	app = await serve('build');
});
afterAll(() => app.close());

/** A paired device, on a small phone, in French. */
async function phone(page: Page, path: string) {
	await page.addInitScript(() => {
		localStorage.setItem('unified-mailbox.token', 'invented-token');
		localStorage.setItem('PARAGLIDE_LOCALE', 'fr');
	});
	await page.setViewportSize({ width: 360, height: 740 });
	await page.goto(`${app.url}${path}`);
}

const largeText = (page: Page) =>
	page.evaluate(() => {
		document.documentElement.style.fontSize = '200%';
	});

eachBrowser('connecting Proton Mail, from the list to a refused login', async (tools) => {
	const { page, violations, expect } = tools;
	await phone(page, '/settings');
	await page.getByRole('button', { name: 'Connecter un compte' }).click();
	await page.getByRole('menuitem', { name: 'Proton Mail' }).click();
	await page.getByRole('heading', { name: 'Connecter Proton Mail' }).waitFor();
	await page.getByLabel('Adresse e-mail').fill('ann@example.com');
	await page.getByLabel('Identifiant').fill('ann');
	await page.getByLabel('Mot de passe').fill('invented');
	await page.getByRole('button', { name: 'Connecter', exact: true }).click();

	const dialog = page.getByRole('dialog', { name: 'Est-ce le bon serveur ?' });
	await dialog.waitFor();
	expect(await dialog.textContent()).toContain(FINGERPRINT);
	await expectNothingWider(tools);
	await largeText(page);
	await expectNothingWider(tools);

	await dialog.getByRole('button', { name: 'Faire confiance et connecter' }).click();
	await page
		.getByRole('alert')
		.getByText(/a refusé l'identifiant/)
		.waitFor();
	expect(await page.getByLabel('Mot de passe').inputValue()).toBe('invented');
	await expectNothingWider(tools);
	expect(await violations()).toEqual([]);
});

eachBrowser('removing an account, and following it', async (tools) => {
	const { page, violations, expect } = tools;
	await phone(page, '/settings');
	await page.getByRole('button', { name: 'Actions pour ann@example.com' }).click();
	await page.getByRole('menuitem', { name: 'Retirer' }).click();
	const dialog = page.getByRole('dialog', { name: 'Retirer ce compte ?' });
	await dialog.waitFor();
	await expectNothingWider(tools);
	await dialog.getByRole('button', { name: 'Retirer' }).click();
	await page.getByText(/Retrait en cours : 1\s200 sur 5\s400/).waitFor();
	await largeText(page);
	await expectNothingWider(tools);
	expect(await violations()).toEqual([]);
});

eachBrowser('an account reconnected elsewhere, on a page left open', async (tools) => {
	const { page, violations, expect } = tools;
	let reconnected = false;
	await page.route('**/api/v1/accounts', async (route) => {
		const response = await route.fetch();
		const body = (await response.json()) as AccountsDto;
		if (reconnected) {
			for (const account of body.accounts) account.status = 'connected';
		}
		await route.fulfill({ response, json: body });
	});
	await phone(page, '/settings');
	const reconnect = page.getByRole('button', { name: 'Reconnecter' });
	await reconnect.waitFor();
	// The loads of the page and of the stream's connection are over: only the event is left.
	await page.waitForTimeout(500);

	reconnected = true;
	app.publish({ type: 'accounts_changed' });
	await reconnect.waitFor({ state: 'detached' });
	expect(await violations()).toEqual([]);
});

eachBrowser('the end of a consent, in a browser that is not paired', async (tools) => {
	const { page, violations, expect } = tools;
	await page.goto(`${app.url}/accounts/oauth?result=denied`);
	await page
		.getByRole('alert')
		.getByText(/The access was not granted/)
		.waitFor();
	await page.getByText(/You can close this page/).waitFor();
	expect(new URL(page.url()).pathname).toBe('/accounts/oauth');
	await expectNothingWider(tools);
	expect(await violations()).toEqual([]);
});

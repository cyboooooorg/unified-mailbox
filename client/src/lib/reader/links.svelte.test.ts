import { beforeEach, describe, expect, it, vi } from 'vitest';
import { page as browser } from 'vitest/browser';
import { render } from 'vitest-browser-svelte';
import { locale } from '../i18n/locale.svelte';
import '../ui/tokens.css';
import '../ui/base.css';
import LinksPanel from './LinksPanel.svelte';

const links = [{ text: 'Listed', url: 'https://example.org/listed' }];

beforeEach(async () => {
	locale.set('en');
	await browser.viewport(1100, 800);
});

describe('a link clicked in the mail that is not in the list', () => {
	it('shows apart, at the top, to copy, with the focus', async () => {
		const writeText = vi.spyOn(navigator.clipboard, 'writeText').mockResolvedValue();
		await render(LinksPanel, { links, open: true, at: 'https://example.org/other' });
		const panel = browser.getByRole('dialog');
		await expect
			.element(panel)
			.toMatchTextContent(/The link you clicked.*example\.org\/other.*Listed/s);
		const copy = panel.getByRole('button', { name: 'Copy https://example.org/other' });
		await expect.element(copy).toHaveFocus();
		await copy.click();
		expect(writeText).toHaveBeenCalledExactlyOnceWith('https://example.org/other');
		vi.restoreAllMocks();
	});

	it('shows with no list at all', async () => {
		await render(LinksPanel, { links: [], open: true, at: 'https://example.org/other' });
		await expect.element(browser.getByRole('dialog')).toMatchTextContent(/example\.org\/other/);
		await expect.element(browser.getByRole('button', { name: 'Links (1)' })).toBeInTheDocument();
	});

	it('brings a clicked link far down a long list on screen', async () => {
		const long = Array.from({ length: 100 }, (_, at) => ({
			text: `Link ${at}`,
			url: `https://example.org/${at}`
		}));
		await render(LinksPanel, { links: long, open: true, at: 'https://example.org/90' });
		const copy = browser.getByRole('button', { name: 'Copy https://example.org/90' });
		await expect.element(copy).toHaveFocus();
		await expect.element(copy).toBeInViewport();
	});

	it.each([null, 'https://example.org/listed'])('adds nothing for %o', async (at) => {
		await render(LinksPanel, { links, open: true, at });
		const panel = browser.getByRole('dialog');
		await expect.element(panel).toBeVisible();
		await expect.element(panel).not.toMatchTextContent(/The link you clicked/);
		expect(panel.element().querySelectorAll('li')).toHaveLength(1);
	});
});

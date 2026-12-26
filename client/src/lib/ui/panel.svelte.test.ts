import Ellipsis from '@lucide/svelte/icons/ellipsis';
import { createRawSnippet } from 'svelte';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { page, userEvent } from 'vitest/browser';
import { render } from 'vitest-browser-svelte';
import './tokens.css';
import './base.css';
import MenuFixture from './fixtures/MenuFixture.svelte';
import { Menu, Panel } from './index';

const children = createRawSnippet(() => ({ render: () => '<p>Unread only</p>' }));

/** What opens: the panel is a dialog, the menu is a menu. */
const content = {
	Panel: () => page.getByRole('dialog', { name: 'Filters' }),
	Menu: () => page.getByRole('menu')
};

const onselect = { move: vi.fn(), mute: vi.fn(), spam: vi.fn() };

async function show(kind: 'Panel' | 'Menu') {
	const target = document.createElement('div');
	Object.assign(target.style, { position: 'absolute', top: '100px', left: '300px' });
	document.body.append(target);
	if (kind === 'Panel') {
		await render(Panel, { target, props: { label: 'Filters', children } });
	} else {
		await render(Menu, {
			target,
			props: {
				label: 'Filters',
				icon: Ellipsis,
				items: [
					{ label: 'Move to inbox', onselect: onselect.move },
					{ label: 'Mute', onselect: onselect.mute, disabled: true },
					{ label: 'Spam', onselect: onselect.spam }
				]
			}
		});
	}
	return page.getByRole('button', { name: 'Filters' });
}

const box = (kind: 'Panel' | 'Menu') => content[kind]().element().getBoundingClientRect();

async function expectSheet(kind: 'Panel' | 'Menu') {
	await vi.waitFor(() => {
		const sheet = box(kind);
		expect([sheet.left, sheet.right]).toEqual([0, document.documentElement.clientWidth]);
		expect(Math.round(sheet.bottom)).toBe(window.innerHeight);
	});
}

async function expectNextTo(kind: 'Panel' | 'Menu', button: { element(): Element }) {
	await vi.waitFor(() => {
		const target = button.element().getBoundingClientRect();
		const gap = box(kind).top - target.bottom;
		expect(gap).toBeGreaterThanOrEqual(0);
		expect(gap).toBeLessThanOrEqual(8);
		expect(box(kind).left).toBeLessThan(target.right);
		expect(box(kind).right).toBeGreaterThan(target.left);
	});
}

beforeEach(async () => {
	await page.viewport(1000, 700);
	await userEvent.unhover(document.body);
	Object.values(onselect).forEach((mock) => mock.mockClear());
});

describe.each(['Panel', 'Menu'] as const)('%s', (kind) => {
	it('opens next to its button on a computer', async () => {
		const button = await show(kind);
		await expect.element(button).toHaveAttribute('aria-expanded', 'false');
		await button.click();
		await expect.element(button).toHaveAttribute('aria-expanded', 'true');
		await expectNextTo(kind, button);
	});

	it('rises from the bottom on a phone', async () => {
		await page.viewport(390, 700);
		const button = await show(kind);
		await button.click();
		await expectSheet(kind);
	});

	it('stays open when the window crosses 600 px', async () => {
		const button = await show(kind);
		await button.click();
		await expect.element(content[kind]()).toBeVisible();
		await page.viewport(390, 700);
		await expectSheet(kind);
		await page.viewport(1000, 700);
		await expectNextTo(kind, button);
	});

	it.each([1000, 390])('at %i px, Escape closes it and returns the focus', async (width) => {
		await page.viewport(width, 700);
		const button = await show(kind);
		await userEvent.keyboard('{Tab}{Enter}');
		await expect.element(content[kind]()).toBeVisible();
		await userEvent.keyboard('{Escape}');
		await expect.element(content[kind]()).not.toBeInTheDocument();
		await expect.element(button).toHaveFocus();
	});

	it.each([1000, 390])('at %i px, gives the page back when it closes, each time', async (width) => {
		await page.viewport(width, 700);
		await show(kind);
		await userEvent.keyboard('{Tab}');
		for (let time = 0; time < 2; time++) {
			await userEvent.keyboard('{Enter}');
			await expect.element(content[kind]()).toBeVisible();
			await userEvent.keyboard('{Escape}');
			await expect.element(content[kind]()).not.toBeInTheDocument();
			await expect.element(document.body).toHaveStyle({ pointerEvents: 'auto' });
			await expect.element(document.body).not.toHaveStyle({ overflow: 'hidden' });
		}
	});

	it('closes when something else is pressed', async () => {
		await page.viewport(390, 700);
		await (await show(kind)).click();
		await expect.element(content[kind]()).toBeVisible();
		await userEvent.click(document.documentElement, { position: { x: 200, y: 20 } });
		await expect.element(content[kind]()).not.toBeInTheDocument();
	});
});

it('Panel shows its content', async () => {
	await (await show('Panel')).click();
	await expect.element(content.Panel().getByText('Unread only')).toBeVisible();
});

describe('Menu', () => {
	const item = (name: string) => page.getByRole('menuitem', { name });

	it('moves with the arrows and selects with Enter', async () => {
		await show('Menu');
		await userEvent.keyboard('{Tab}{Enter}');
		await expect.element(item('Move to inbox')).toHaveFocus();
		await userEvent.keyboard('{ArrowDown}');
		await expect.element(item('Spam')).toHaveFocus();
		await userEvent.keyboard('{Enter}');
		await vi.waitFor(() => expect(onselect.spam).toHaveBeenCalledOnce());
		expect(onselect.move).not.toHaveBeenCalled();
		await expect.element(content.Menu()).not.toBeInTheDocument();
	});

	it('rings the item reached with the keyboard', async () => {
		await show('Menu');
		await userEvent.keyboard('{Tab}{Enter}');
		await expect.element(item('Move to inbox')).toHaveFocus();
		await expect
			.element(item('Move to inbox'))
			.toHaveStyle({ outlineStyle: 'solid', outlineWidth: '2px' });
	});

	it('marks the current item without a ring after a press, and still with the arrows', async () => {
		document.documentElement.dataset.palette = 'ledger';
		document.documentElement.dataset.mode = 'light';
		await page.viewport(390, 700);
		await (await show('Menu')).click();
		await expect.element(item('Move to inbox')).toHaveFocus();
		await expect.element(item('Move to inbox')).toHaveStyle({ outlineStyle: 'none' });
		await userEvent.keyboard('{ArrowDown}');
		await expect.element(item('Spam')).toHaveFocus();
		expect(getComputedStyle(item('Spam').element()).boxShadow).toContain('rgb(10, 106, 76)');
	});

	it('keeps a disabled item in its place, without effect', async () => {
		await (await show('Menu')).click();
		await expect.element(item('Mute')).toHaveAttribute('aria-disabled', 'true');
		(item('Mute').element() as HTMLElement).click();
		expect(onselect.mute).not.toHaveBeenCalled();
		await expect.element(content.Menu()).toBeVisible();
	});

	it.each([
		[1000, 38],
		[390, 44]
	])('at %i px wide, its items are at least %i px tall', async (width, height) => {
		await page.viewport(width, 700);
		await (await show('Menu')).click();
		await expect.element(item('Spam')).toBeVisible();
		expect(item('Spam').element().getBoundingClientRect().height).toBeGreaterThanOrEqual(height);
	});

	it.each([1000, 390])('at %i px wide, opens above the dialog it is in', async (width) => {
		await page.viewport(width, 700);
		const onselect = vi.fn();
		await render(MenuFixture, { onselect });
		await page.getByRole('button', { name: 'More actions' }).click();
		await item('Confirm spam').click();
		await page.getByRole('button', { name: 'Folder' }).click();
		await expect.element(item('Archive')).toBeVisible();
		await vi.waitFor(() => {
			const { left, top, width, height } = item('Archive').element().getBoundingClientRect();
			const above = document.elementFromPoint(left + width / 2, top + height / 2);
			expect(item('Archive').element().contains(above)).toBe(true);
		});
	});

	it('is above the dialog before the browser draws a frame', async () => {
		await page.viewport(1000, 700);
		await render(MenuFixture, { onselect: vi.fn() });
		await page.getByRole('button', { name: 'More actions' }).click();
		await item('Confirm spam').click();
		await expect.element(page.getByRole('button', { name: 'Folder' })).toBeVisible();
		// Bits UI copies the order of the content to its wrapper in a frame, late on a slow device.
		const frame = vi.spyOn(window, 'requestAnimationFrame').mockReturnValue(0);
		try {
			page
				.getByRole('button', { name: 'Folder' })
				.element()
				.dispatchEvent(
					new PointerEvent('pointerdown', {
						bubbles: true,
						cancelable: true,
						button: 0,
						pointerType: 'mouse'
					})
				);
			await vi.waitFor(() => {
				const { left, top, width, height } = item('Archive').element().getBoundingClientRect();
				const above = document.elementFromPoint(left + width / 2, top + height / 2);
				expect(item('Archive').element().contains(above)).toBe(true);
			});
		} finally {
			frame.mockRestore();
		}
	});
});

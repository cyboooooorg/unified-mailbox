import Archive from '@lucide/svelte/icons/archive';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { page, userEvent } from 'vitest/browser';
import { render } from 'vitest-browser-svelte';
import './tokens.css';
import './base.css';
import DialogFixture from './fixtures/DialogFixture.svelte';
import { IconButton, Menu } from './index';

beforeEach(async () => {
	await page.viewport(1000, 700);
	// Away from where the next button shows.
	await userEvent.unhover(document.body);
});

/** A button at a place where its tooltip has room, or at the right edge. */
async function iconButton(props: Partial<Parameters<typeof IconButton>[1]> = {}, right = '400px') {
	const target = document.createElement('div');
	Object.assign(target.style, { position: 'absolute', top: '300px', right });
	document.body.append(target);
	const screen = await render(IconButton, {
		target,
		props: { label: 'Archive', icon: Archive, ...props }
	});
	return screen.getByRole('button', { name: 'Archive' });
}

const tooltip = () => page.getByRole('tooltip');

describe('IconButton', () => {
	it.each([
		[1000, 38],
		[390, 44]
	])('at %i px wide, is a square of %i px', async (width, side) => {
		await page.viewport(width, 700);
		const box = (await iconButton({}, '20px')).element().getBoundingClientRect();
		expect([box.width, box.height]).toEqual([side, side]);
	});

	it('says whether it is pressed, only when it is a toggle', async () => {
		await expect.element(await iconButton()).not.toHaveAttribute('aria-pressed');
	});

	it.each([true, false])('says that it is pressed: %s', async (pressed) => {
		await expect
			.element(await iconButton({ pressed }))
			.toHaveAttribute('aria-pressed', String(pressed));
	});

	it('calls back when pressed, by mouse and by keyboard', async () => {
		const onclick = vi.fn();
		const button = await iconButton({ onclick });
		await button.click();
		expect(onclick).toHaveBeenCalledTimes(1);
		await userEvent.keyboard('{Enter}');
		expect(onclick).toHaveBeenCalledTimes(2);
	});

	it('does nothing when disabled', async () => {
		const onclick = vi.fn();
		const button = await iconButton({ onclick, disabled: true });
		await expect.element(button).toBeDisabled();
		(button.element() as HTMLButtonElement).click();
		expect(onclick).not.toHaveBeenCalled();
	});
});

it('IconButton does not submit the form it is in', async () => {
	const form = document.createElement('form');
	const submitted = vi.fn((event: SubmitEvent) => event.preventDefault());
	form.addEventListener('submit', submitted);
	document.body.append(form);
	const props = { label: 'Archive', icon: Archive };
	const screen = await render(IconButton, { target: form, props });
	await screen.getByRole('button', { name: 'Archive' }).click();
	expect(submitted).not.toHaveBeenCalled();
	form.remove();
});

describe('Tooltip', () => {
	it('shows the name next to the button under the pointer', async () => {
		const button = await iconButton();
		await button.hover();
		await expect.element(tooltip()).toHaveTextContent('Archive');
		await vi.waitFor(() => {
			const [tip, target] = [tooltip(), button].map((one) => one.element().getBoundingClientRect());
			const gap = Math.max(target.top - tip.bottom, tip.top - target.bottom);
			expect(gap).toBeGreaterThanOrEqual(0);
			expect(gap).toBeLessThanOrEqual(12);
			expect(tip.left).toBeLessThan(target.right);
			expect(tip.right).toBeGreaterThan(target.left);
		});
	});

	it('shows with the keyboard, and Escape hides it', async () => {
		await iconButton();
		await userEvent.keyboard('{Tab}');
		await expect.element(tooltip()).toBeVisible();
		await userEvent.keyboard('{Escape}');
		await expect.element(tooltip()).not.toBeInTheDocument();
	});

	it('is not read again after the name it repeats', async () => {
		const button = await iconButton();
		await button.hover();
		await expect.element(tooltip()).toBeVisible();
		await expect.element(button).not.toHaveAttribute('aria-describedby');
	});

	it('stays hidden when a menu closed with the mouse gives the focus back', async () => {
		const screen = await render(Menu, {
			label: 'More actions',
			icon: Archive,
			items: [{ label: 'Snooze', onselect: () => {} }]
		});
		const button = screen.getByRole('button', { name: 'More actions' });
		await button.click();
		await page.getByRole('menuitem', { name: 'Snooze' }).click();
		await expect.element(button).toHaveFocus();
		// Longer than the delay before a tooltip.
		await new Promise((done) => setTimeout(done, 600));
		await expect.element(tooltip()).not.toBeInTheDocument();
	});

	it('stays inside the window at its right edge', async () => {
		const button = await iconButton({ label: 'Archive' }, '0px');
		await button.hover();
		await expect.element(tooltip()).toBeVisible();
		await vi.waitFor(() => {
			const tip = tooltip().element().getBoundingClientRect();
			expect(tip.left).toBeGreaterThan(500);
			expect(tip.right).toBeLessThanOrEqual(document.documentElement.clientWidth);
		});
	});
});

describe('Dialog', () => {
	const dialog = () => page.getByRole('dialog', { name: 'Remove the account?' });

	it('has a name and a description, and takes the focus', async () => {
		const screen = await render(DialogFixture);
		await screen.getByRole('button', { name: 'Remove' }).click();
		await expect.element(dialog()).toHaveAccessibleDescription('Its mail stays on the server.');
		await vi.waitFor(() => expect(dialog().element().contains(document.activeElement)).toBe(true));
	});

	it('keeps the focus inside', async () => {
		await render(DialogFixture);
		await userEvent.keyboard('{Tab}{Enter}');
		const cancel = page.getByRole('button', { name: 'Cancel' });
		const confirm = page.getByRole('button', { name: 'Confirm' });
		await expect.element(cancel).toHaveFocus();
		await userEvent.keyboard('{Tab}');
		await expect.element(confirm).toHaveFocus();
		await userEvent.keyboard('{Tab}');
		await expect.element(cancel).toHaveFocus();
	});

	it('gives the page back when it closes, each time', async () => {
		const screen = await render(DialogFixture);
		const opener = screen.getByRole('button', { name: 'Remove' });
		await userEvent.keyboard('{Tab}');
		for (let time = 0; time < 2; time++) {
			await userEvent.keyboard('{Enter}');
			await expect.element(dialog()).toBeVisible();
			await userEvent.keyboard('{Escape}');
			await expect.element(dialog()).not.toBeInTheDocument();
			await expect.element(opener).toHaveFocus();
			await expect.element(document.body).toHaveStyle({ pointerEvents: 'auto' });
			await expect.element(document.body).not.toHaveStyle({ overflow: 'hidden' });
		}
	});
});

// The menu opens when the button of the mouse goes down: in a narrow window, the
// sheet comes under the pointer before it goes up.
it('chooses nothing in a sheet when the press started before it', async () => {
	await page.viewport(390, 700);
	const onselect = vi.fn();
	const screen = await render(Menu, { label: 'More', items: [{ label: 'Remove', onselect }] });
	const mouse = { bubbles: true, cancelable: true, pointerType: 'mouse', button: 0 };
	screen
		.getByRole('button', { name: 'More' })
		.element()
		.dispatchEvent(new PointerEvent('pointerdown', mouse));
	const item = screen.getByRole('menuitem', { name: 'Remove' });
	await expect.element(item).toBeVisible();
	item.element().dispatchEvent(new PointerEvent('pointerup', mouse));
	await new Promise((resolve) => setTimeout(resolve, 50));
	expect(onselect).not.toHaveBeenCalled();
	await expect.element(item).toBeVisible();
	await item.click();
	await vi.waitFor(() => expect(onselect).toHaveBeenCalledOnce());
	await page.viewport(1000, 700);
});

import { expect, it, vi } from 'vitest';
import { render } from 'vitest-browser-svelte';
import './tokens.css';
import Checkbox from './Checkbox.svelte';
import Chip from './Chip.svelte';

it('is removed by a press anywhere on it', async () => {
	const onremove = vi.fn();
	const screen = await render(Chip, { label: 'Unread', removeLabel: 'Remove Unread', onremove });
	await screen.getByRole('button', { name: 'Remove Unread' }).click();
	expect(onremove).toHaveBeenCalledTimes(1);
});

it('is no button when it cannot be removed', async () => {
	const screen = await render(Chip, { label: 'Everywhere' });
	await expect.element(screen.getByText('Everywhere')).toBeVisible();
	expect(screen.getByRole('button').query()).toBeNull();
});

it('is outlined when it is quiet, and still removed by a press', async () => {
	const onremove = vi.fn();
	const chip = { removeLabel: 'Remove', onremove };
	const added = await render(Chip, { ...chip, label: 'Unread' });
	const filled = getComputedStyle(added.getByRole('button').element());
	expect(filled.backgroundColor).toBe('rgb(23, 23, 26)');
	await added.unmount();

	const screen = await render(Chip, { ...chip, label: 'Inbox', quiet: true });
	const button = screen.getByRole('button');
	const outlined = getComputedStyle(button.element());
	expect(outlined.backgroundColor).toBe('rgba(0, 0, 0, 0)');
	expect(outlined.borderTopColor).toBe('rgb(98, 98, 107)');
	expect(outlined.color).toBe('rgb(23, 23, 26)');
	await button.click();
	expect(onremove).toHaveBeenCalledOnce();
});

it('is plain text when it cannot be removed', async () => {
	const screen = await render(Chip, { label: 'Everywhere' });
	const text = getComputedStyle(screen.getByText('Everywhere').element().parentElement!);
	expect(text.backgroundColor).toBe('rgba(0, 0, 0, 0)');
	expect(text.borderTopColor).toBe('rgba(0, 0, 0, 0)');
	expect(text.color).toBe('rgb(98, 98, 107)');
});

it('keeps the name of a checkbox whose label is hidden', async () => {
	const onchange = vi.fn();
	const screen = await render(Checkbox, {
		label: 'Select a mail',
		hideLabel: true,
		checked: false,
		onchange
	});
	expect(screen.getByText('Select a mail').element().getBoundingClientRect().width).toBe(1);
	await screen.getByRole('checkbox', { name: 'Select a mail' }).click();
	expect(onchange).toHaveBeenCalledExactlyOnceWith(true);
});

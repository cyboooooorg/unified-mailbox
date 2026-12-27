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

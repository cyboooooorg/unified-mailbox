import { createRawSnippet } from 'svelte';
import { expect, it, vi } from 'vitest';
import { userEvent } from 'vitest/browser';
import { render } from 'vitest-browser-svelte';
import './tokens.css';
import SearchField from './SearchField.svelte';

const props = () => ({
	label: 'Search the mails',
	placeholder: 'Search',
	value: '',
	onsubmit: vi.fn(),
	oninput: vi.fn(),
	onleave: vi.fn(),
	helpLabel: 'Search help',
	help: createRawSnippet(() => ({ render: () => '<p>from:agency</p>' }))
});

it('sends its line on Enter, and stays where it is', async () => {
	const own = props();
	const screen = await render(SearchField, own);
	const field = screen.getByRole('searchbox', { name: 'Search the mails' });
	await field.fill('agency');
	await userEvent.keyboard('{Enter}');
	expect(own.onsubmit).toHaveBeenCalledOnce();
	await expect.element(field).toHaveFocus();
	await expect.element(field).toHaveValue('agency');
});

it('is emptied by Escape, then left by it', async () => {
	const own = props();
	const screen = await render(SearchField, own);
	const field = screen.getByRole('searchbox');
	await field.fill('agency');
	await userEvent.keyboard('{Escape}');
	await expect.element(field).toHaveValue('');
	expect(own.onleave).not.toHaveBeenCalled();
	// Emptied is changed: the error of the line goes with it.
	expect(own.oninput).toHaveBeenCalledTimes(2);
	await userEvent.keyboard('{Escape}');
	expect(own.onleave).toHaveBeenCalledOnce();
});

it('leaves Escape to a word being composed', async () => {
	const own = props();
	const screen = await render(SearchField, own);
	const field = screen.getByRole('searchbox');
	await field.fill('agency');
	const escape = (isComposing: boolean) => {
		const event = new KeyboardEvent('keydown', {
			key: 'Escape',
			bubbles: true,
			cancelable: true,
			isComposing
		});
		field.element().dispatchEvent(event);
		return event.defaultPrevented;
	};
	expect(escape(true)).toBe(false);
	await expect.element(field).toHaveValue('agency');
	expect(escape(false)).toBe(true);
	await expect.element(field).toHaveValue('');
});

it('says what is wrong, for a screen reader too', async () => {
	const own = props();
	const screen = await render(SearchField, own);
	const field = screen.getByRole('searchbox');
	await expect.element(field).not.toHaveAttribute('aria-invalid');
	await screen.rerender({ ...own, error: 'Not a day.' });
	await expect.element(screen.getByRole('alert')).toHaveTextContent('Not a day.');
	await expect.element(field).toHaveAttribute('aria-invalid', 'true');
	await expect.element(field).toHaveAccessibleDescription('Not a day.');
});

it('opens its help from its button', async () => {
	const screen = await render(SearchField, props());
	await screen.getByRole('button', { name: 'Search help' }).click();
	await expect.element(screen.getByText('from:agency')).toBeVisible();
	await userEvent.unhover(screen.getByRole('button', { name: 'Search help' }));
});

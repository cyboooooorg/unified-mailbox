import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { page, userEvent } from 'vitest/browser';
import { render } from 'vitest-browser-svelte';
import './tokens.css';
import './base.css';
import { ColorChoice, TextArea } from './index';

const colors = [
	{ value: '#e8590c', label: 'Orange' },
	{ value: '#2f9e44', label: 'Green' }
];

const props = (value: string) => ({
	label: 'Colour',
	value,
	colors,
	otherLabel: 'Other',
	pickLabel: 'Choose the colour'
});

beforeEach(async () => {
	Object.assign(document.documentElement.dataset, { palette: 'ledger', mode: 'light' });
	await page.viewport(360, 700);
});

describe('ColorChoice', () => {
	it('is a group of named colours, chosen with the arrows', async () => {
		const screen = await render(ColorChoice, props('#e8590c'));
		await expect.element(screen.getByRole('group', { name: 'Colour' })).toBeInTheDocument();
		await expect.element(screen.getByRole('radio', { name: 'Orange' })).toBeChecked();
		expect(screen.getByLabelText('Choose the colour').elements()).toHaveLength(0);
		await userEvent.keyboard('{Tab}{ArrowRight}');
		await expect.element(screen.getByRole('radio', { name: 'Green' })).toBeChecked();
	});

	it('opens on "Other" for another colour, and takes the one picked', async () => {
		const screen = await render(ColorChoice, props('#123456'));
		await expect.element(screen.getByRole('radio', { name: 'Other' })).toBeChecked();
		const input = screen.getByLabelText('Choose the colour');
		await expect.element(input).toHaveValue('#123456');
		await input.fill('#2f9e44');
		// Still "Other", though one of the offered colours was picked there.
		await expect.element(screen.getByRole('radio', { name: 'Other' })).toBeChecked();
		await screen.getByRole('radio', { name: 'Orange' }).click();
		expect(screen.getByLabelText('Choose the colour').elements()).toHaveLength(0);
	});

	describe('the picker', () => {
		const spy = () => vi.spyOn(HTMLInputElement.prototype, 'showPicker');
		let show: ReturnType<typeof spy>;
		beforeEach(() => {
			show = spy().mockImplementation(() => {});
		});
		afterEach(() => show.mockRestore());

		it('opens at a press on "Other"', async () => {
			const screen = await render(ColorChoice, props('#e8590c'));
			await screen.getByRole('radio', { name: 'Other' }).click();
			expect(show).toHaveBeenCalledOnce();
		});

		it('stays shut when the arrows reach "Other"', async () => {
			const screen = await render(ColorChoice, props('#2f9e44'));
			await userEvent.keyboard('{Tab}{ArrowRight}');
			await expect.element(screen.getByRole('radio', { name: 'Other' })).toBeChecked();
			await expect.element(screen.getByLabelText('Choose the colour')).toBeInTheDocument();
			expect(show).not.toHaveBeenCalled();
		});

		it('leaves its field to press when it cannot be opened', async () => {
			show.mockImplementation(() => {
				throw new DOMException('invented', 'NotAllowedError');
			});
			const screen = await render(ColorChoice, props('#e8590c'));
			await screen.getByRole('radio', { name: 'Other' }).click();
			await expect.element(screen.getByLabelText('Choose the colour')).toBeInTheDocument();
		});
	});

	it('knows a colour written in capitals', async () => {
		const screen = await render(ColorChoice, props('#2F9E44'));
		await expect.element(screen.getByRole('radio', { name: 'Green' })).toBeChecked();
	});

	it('gives each colour 44 px to touch, and its dot the colour', async () => {
		const screen = await render(ColorChoice, props('#e8590c'));
		const radio = screen.getByRole('radio', { name: 'Green' }).element();
		const box = radio.getBoundingClientRect();
		expect(Math.min(box.width, box.height)).toBeGreaterThanOrEqual(44);
		const dot = radio.nextElementSibling!;
		expect(getComputedStyle(dot).backgroundColor).toBe('rgb(47, 158, 68)');
	});
});

describe('TextArea', () => {
	it('is a labelled text of several lines', async () => {
		const screen = await render(TextArea, { label: 'Description', value: 'One\nTwo' });
		const field = screen.getByRole('textbox', { name: 'Description' });
		await expect.element(field).toHaveValue('One\nTwo');
		expect(field.element().tagName).toBe('TEXTAREA');
		// The font of the app, not the browser's monospace.
		expect(getComputedStyle(field.element()).fontFamily).toContain('Schibsted');
	});
});

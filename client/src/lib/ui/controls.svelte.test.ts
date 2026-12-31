import { createRawSnippet } from 'svelte';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { page, userEvent } from 'vitest/browser';
import { render } from 'vitest-browser-svelte';
import './tokens.css';
import './base.css';
import { Button, Checkbox, ErrorMessage, RadioGroup, Select, Tag, TextField } from './index';

// Ledger, light: its --accent and --mute differ from its text colour.
const ACCENT = 'rgb(10, 106, 76)';
const MUTE = 'rgb(82, 99, 91)';

const text = (value: string) => createRawSnippet(() => ({ render: () => `<span>${value}</span>` }));
const options = [
	{ value: 'light', label: 'Light' },
	{ value: 'dark', label: 'Dark' }
];

beforeEach(async () => {
	Object.assign(document.documentElement.dataset, { palette: 'ledger', mode: 'light' });
	await page.viewport(1000, 700);
});

describe('Button', () => {
	it('is pressed with the keyboard', async () => {
		const onclick = vi.fn();
		await render(Button, { children: text('Save'), onclick });
		await userEvent.keyboard('{Tab}{Enter}');
		expect(onclick).toHaveBeenCalledOnce();
	});

	it('does nothing when disabled', async () => {
		const onclick = vi.fn();
		const screen = await render(Button, { children: text('Save'), onclick, disabled: true });
		const button = screen.getByRole('button', { name: 'Save' });
		await expect.element(button).toBeDisabled();
		(button.element() as HTMLButtonElement).click();
		expect(onclick).not.toHaveBeenCalled();
	});

	it.each([
		['submit', 1],
		['button', 0]
	] as const)('of type %s submits its form %i time(s)', async (type, times) => {
		const form = document.createElement('form');
		const submitted = vi.fn((event: SubmitEvent) => event.preventDefault());
		form.addEventListener('submit', submitted);
		document.body.append(form);
		const screen = await render(Button, {
			target: form,
			props: { children: text('Send'), ...(type === 'submit' ? { type } : {}) }
		});
		await screen.getByRole('button', { name: 'Send' }).click();
		expect(submitted).toHaveBeenCalledTimes(times);
		form.remove();
	});

	it('shows the focus with a 2 px ring of the accent colour', async () => {
		const screen = await render(Button, { children: text('Save') });
		await userEvent.keyboard('{Tab}');
		const button = screen.getByRole('button', { name: 'Save' });
		await expect.element(button).toHaveFocus();
		await expect
			.element(button)
			.toHaveStyle({ outlineWidth: '2px', outlineStyle: 'solid', outlineColor: ACCENT });
	});
});

describe('TextField', () => {
	it('is named by its label, and passes the native attributes on', async () => {
		const screen = await render(TextField, { label: 'Name', value: 'Phone', maxlength: 64 });
		const field = screen.getByLabelText('Name');
		await expect.element(field).toHaveValue('Phone');
		await expect.element(field).toHaveAttribute('maxlength', '64');
		await expect.element(field).toHaveStyle({ borderTopColor: MUTE });
	});

	it('gives back what is typed', async () => {
		const props = $state({ label: 'Name', value: '' });
		await render(TextField, {
			label: 'Name',
			get value() {
				return props.value;
			},
			set value(value) {
				props.value = value;
			}
		});
		await userEvent.keyboard('{Tab}Tablet');
		expect(props.value).toBe('Tablet');
	});

	it('is large enough on a phone for Safari not to zoom the page', async () => {
		await page.viewport(390, 700);
		const screen = await render(TextField, { label: 'Name', value: '' });
		await expect.element(screen.getByLabelText('Name')).toHaveStyle({ fontSize: '16px' });
	});
});

describe('Select', () => {
	it('is large enough on a phone for Safari not to zoom the page', async () => {
		await page.viewport(390, 700);
		const props = { label: 'Mode', value: 'light', options, onchange: vi.fn() };
		const screen = await render(Select, props);
		await expect.element(screen.getByLabelText('Mode')).toHaveStyle({ fontSize: '16px' });
	});

	it('gives the chosen value', async () => {
		const onchange = vi.fn();
		const screen = await render(Select, { label: 'Mode', value: 'light', options, onchange });
		const select = screen.getByLabelText('Mode');
		await expect.element(select).toHaveValue('light');
		await userEvent.selectOptions(select, 'dark');
		expect(onchange.mock.calls).toEqual([['dark']]);
	});

	it('goes back to its value when the choice is not kept', async () => {
		let refuse: () => void = () => {};
		const onchange = () => new Promise<void>((resolve) => (refuse = resolve));
		const screen = await render(Select, { label: 'Mode', value: 'light', options, onchange });
		const select = screen.getByLabelText('Mode');
		await userEvent.selectOptions(select, 'dark');
		await expect.element(select).toHaveValue('dark');
		refuse();
		await expect.element(select).toHaveValue('light');
	});
});

describe('RadioGroup', () => {
	it('is a named group whose value is selected', async () => {
		const props = { label: 'Mode', value: 'dark', options, onchange: vi.fn() };
		const screen = await render(RadioGroup, props);
		await expect.element(screen.getByRole('group', { name: 'Mode' })).toBeVisible();
		await expect.element(screen.getByRole('radio', { name: 'Dark' })).toBeChecked();
		await expect.element(screen.getByRole('radio', { name: 'Light' })).not.toBeChecked();
	});

	it('changes with the arrow keys', async () => {
		const onchange = vi.fn();
		await render(RadioGroup, { label: 'Mode', value: 'light', options, onchange });
		await userEvent.keyboard('{Tab}{ArrowRight}');
		expect(onchange.mock.calls).toEqual([['dark']]);
	});

	it('does not share its choice with another group', async () => {
		const onchange = vi.fn();
		const one = await render(RadioGroup, { label: 'One', value: 'light', options, onchange });
		const other = await render(RadioGroup, { label: 'Other', value: 'light', options, onchange });
		for (const [screen, name] of [[one, 'One'] as const, [other, 'Other'] as const]) {
			const group = screen.getByRole('group', { name });
			await expect.element(group.getByRole('radio', { name: 'Light' })).toBeChecked();
		}
	});

	it('names an explained option by its label, and describes it by its sentence', async () => {
		const screen = await render(RadioGroup, {
			label: 'Mode',
			value: 'light',
			options: [
				{ value: 'light', label: 'Light', description: 'Like paper.' },
				{ value: 'dark', label: 'Dark', description: 'Like the night.' }
			],
			onchange: vi.fn()
		});
		const dark = screen.getByRole('radio', { name: 'Dark', exact: true });
		await expect.element(dark).toHaveAccessibleDescription('Like the night.');
		await expect.element(screen.getByText('Like the night.')).toBeVisible();
	});

	it('shows the focus on the option, whose radio is hidden', async () => {
		const screen = await render(RadioGroup, {
			label: 'Mode',
			value: 'light',
			options,
			onchange: vi.fn()
		});
		await userEvent.keyboard('{Tab}');
		const option = screen.getByRole('radio', { name: 'Light' }).element().closest('label');
		await expect.element(option).toHaveStyle({ outlineWidth: '2px', outlineColor: ACCENT });
	});
});

describe('Checkbox', () => {
	it('changes with the space bar', async () => {
		const screen = await render(Checkbox, { label: 'Hide spam', checked: false });
		const box = screen.getByRole('checkbox', { name: 'Hide spam' });
		await expect.element(box).toHaveStyle({ borderTopColor: MUTE });
		await userEvent.keyboard('{Tab} ');
		await expect.element(box).toBeChecked();
	});

	it('gives its state back', async () => {
		const state = $state({ checked: false });
		await render(Checkbox, {
			label: 'Hide spam',
			get checked() {
				return state.checked;
			},
			set checked(value) {
				state.checked = value;
			}
		});
		await userEvent.keyboard('{Tab} ');
		expect(state.checked).toBe(true);
	});

	it('does not change when disabled', async () => {
		const screen = await render(Checkbox, { label: 'Hide spam', checked: true, disabled: true });
		const box = screen.getByRole('checkbox', { name: 'Hide spam' });
		await expect.element(box).toBeDisabled();
		await expect.element(box).toBeChecked();
	});
});

describe('Tag', () => {
	it('puts the colour on the dot, never on the name', async () => {
		const screen = await render(Tag, { name: 'Travel', color: '#ff0000' });
		const name = screen.getByText('Travel');
		await expect.element(name).toHaveStyle({ color: MUTE });
		const dot = getComputedStyle(name.element(), '::before');
		expect(dot.backgroundColor).toBe('rgb(255, 0, 0)');
	});
});

it.each([
	[1000, 38],
	[390, 32]
])('at %i px wide, a compact button is %i px tall', async (width, height) => {
	await page.viewport(width, 700);
	const screen = await render(Button, { compact: true, children: text('Links') });
	expect(screen.getByRole('button').element().getBoundingClientRect().height).toBe(height);
});

it('on a phone, a compact button catches a finger on 44 px', async () => {
	await page.viewport(390, 700);
	const screen = await render(Button, { compact: true, children: text('Links') });
	const button = screen.getByRole('button').element() as HTMLElement;
	button.style.margin = '20px';
	const { left, width, top, bottom } = button.getBoundingClientRect();
	const at = (y: number) => document.elementFromPoint(left + width / 2, y);
	expect(at(top - 5.5)).toBe(button);
	expect(at(bottom + 5.5)).toBe(button);
	expect(at(top - 8)).not.toBe(button);
});

it('ErrorMessage is announced, unless the page has several', async () => {
	const screen = await render(ErrorMessage, { children: text('It failed.') });
	await expect.element(screen.getByRole('alert')).toHaveTextContent('It failed.');
	await screen.rerender({ alert: false });
	await expect.element(screen.getByRole('alert')).not.toBeInTheDocument();
	await expect.element(screen.getByText('It failed.')).toBeVisible();
});

it.each([
	[1000, 38],
	[390, 44]
])('at %i px wide, every control is at least %i px tall', async (width, height) => {
	await page.viewport(width, 700);
	const onchange = vi.fn();
	const button = await render(Button, { children: text('Save') });
	const field = await render(TextField, { label: 'Name', value: '' });
	const select = await render(Select, { label: 'Language', value: 'light', options, onchange });
	const radios = await render(RadioGroup, { label: 'Mode', value: 'light', options, onchange });
	const checkbox = await render(Checkbox, { label: 'Hide spam', checked: false });
	const targets = {
		button: button.getByRole('button').element(),
		field: field.getByLabelText('Name').element(),
		select: select.getByLabelText('Language').element(),
		radio: radios.getByRole('radio', { name: 'Dark' }).element().closest('label'),
		checkbox: checkbox.getByRole('checkbox').element().closest('label')
	};
	for (const [name, target] of Object.entries(targets)) {
		expect(target?.getBoundingClientRect().height, name).toBeGreaterThanOrEqual(height);
	}
});

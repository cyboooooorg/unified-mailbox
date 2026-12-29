import { flushSync } from 'svelte';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { page, userEvent } from 'vitest/browser';
import { render } from 'vitest-browser-svelte';
import './tokens.css';
import './base.css';
import { locale } from '../i18n/locale.svelte';
import DialogFixture from './fixtures/DialogFixture.svelte';
import { MESSAGE_MS, Messages, messages } from './index';

beforeEach(async () => {
	locale.set('en');
	await page.viewport(1000, 700);
	await userEvent.unhover(document.body);
	await render(Messages);
	// The time only: the browser keeps its own clock for the rest.
	vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
});

afterEach(() => {
	vi.advanceTimersByTime(MESSAGE_MS);
	vi.useRealTimers();
});

const region = () => page.getByRole('status');
const undoButton = () => page.getByRole('button', { name: 'Undo' });

function show(...args: Parameters<typeof messages.show>) {
	messages.show(...args);
	flushSync();
}

function wait(ms: number) {
	vi.advanceTimersByTime(ms);
	flushSync();
}

it('is said in a region that was there before it', async () => {
	await expect.element(region()).toBeInTheDocument();
	await expect.element(region()).toHaveTextContent('');
	show('Archived.');
	await expect.element(region()).toHaveTextContent('Archived.');
	await expect.element(undoButton()).not.toBeInTheDocument();
});

it('goes away after 8 seconds', () => {
	expect(MESSAGE_MS).toBe(8000);
	show('Archived.');
	wait(7900);
	expect(region().element().textContent).toContain('Archived.');
	wait(100);
	expect(region().element().textContent?.trim()).toBe('');
});

it('undoes once, then goes away', async () => {
	const undo = vi.fn();
	show('Archived.', { undo });
	await undoButton().click();
	expect(undo).toHaveBeenCalledOnce();
	await expect.element(region()).toHaveTextContent('');
});

it('gives a second message its own 8 seconds', () => {
	const first = vi.fn();
	const second = vi.fn();
	show('Archived.', { undo: first });
	wait(5000);
	show('Locked.', { undo: second });
	expect(region().element().textContent).not.toContain('Archived.');
	wait(7900);
	expect(region().element().textContent).toContain('Locked.');
	(undoButton().element() as HTMLButtonElement).click();
	expect(second).toHaveBeenCalledOnce();
	expect(first).not.toHaveBeenCalled();
});

it('waits while the pointer is on it', async () => {
	show('Archived.', { undo: vi.fn() });
	wait(5000);
	await page.getByText('Archived.').hover();
	wait(20_000);
	expect(region().element().textContent).toContain('Archived.');
	await userEvent.unhover(document.body);
	await userEvent.hover(document.documentElement, { position: { x: 5, y: 5 } });
	// 8 s again from here, less what Vitest itself advanced while the pointer moved.
	wait(6000);
	expect(region().element().textContent).toContain('Archived.');
	wait(2000);
	expect(region().element().textContent?.trim()).toBe('');
});

it('waits while Undo has the focus', () => {
	show('Archived.', { undo: vi.fn() });
	const button = undoButton().element() as HTMLButtonElement;
	button.focus();
	flushSync();
	wait(20_000);
	expect(region().element().textContent).toContain('Archived.');
	button.blur();
	flushSync();
	wait(7900);
	expect(region().element().textContent).toContain('Archived.');
	wait(100);
	expect(region().element().textContent?.trim()).toBe('');
});

it('does not wait for a button that a second message took away', () => {
	show('Archived.', { undo: vi.fn() });
	(undoButton().element() as HTMLButtonElement).focus();
	flushSync();
	show('Saved.');
	wait(MESSAGE_MS);
	expect(region().element().textContent?.trim()).toBe('');
});

it('lets the next message go after a press on Undo', async () => {
	show('Archived.', { undo: vi.fn() });
	await undoButton().click();
	show('Saved.');
	wait(MESSAGE_MS);
	expect(region().element().textContent?.trim()).toBe('');
});

it('says the same text twice', () => {
	show('Archived.');
	const first = page.getByText('Archived.').element();
	show('Archived.');
	expect(page.getByText('Archived.').element()).not.toBe(first);
});

it('keeps a long text and Undo inside a small phone, twice as large', async () => {
	await page.viewport(360, 700);
	document.documentElement.style.fontSize = '200%';
	try {
		show(`https://example.org/${'long'.repeat(30)}`, { undo: vi.fn() });
		for (const element of [undoButton().element(), region().element().firstElementChild!]) {
			const { left, right } = element.getBoundingClientRect();
			expect(left).toBeGreaterThanOrEqual(0);
			expect(right).toBeLessThanOrEqual(360);
		}
	} finally {
		document.documentElement.style.fontSize = '';
	}
});

it('can be undone while a dialog is open', async () => {
	const undo = vi.fn();
	const screen = await render(DialogFixture);
	await screen.getByRole('button', { name: 'Remove' }).click();
	await expect.element(page.getByRole('dialog')).toBeVisible();
	show('Archived.', { undo });
	// Hidden from the accessibility tree by the dialog, but on screen.
	await page.getByRole('button', { name: 'Undo', includeHidden: true }).click();
	expect(undo).toHaveBeenCalledOnce();
});

it('says how an action ended without taking the Undo of a later one', () => {
	const undo = vi.fn();
	const text = () => messages.current?.text;
	const first = messages.show('Archived.', { undo });
	messages.follow('One failed.', { of: first, undo });
	expect(text()).toBe('One failed.');
	expect(messages.current?.undo).toBe(undo);
	messages.show('Moved.', { undo });
	messages.follow('Two failed.', { of: first, undo });
	messages.follow('Action undone.', { minor: true });
	expect(text()).toBe('Moved.');
	messages.hide();
	expect(text()).toBe('Two failed.');
	expect(messages.current?.undo).toBeUndefined();
	messages.follow('Action undone.', { minor: true });
	expect(text()).toBe('Action undone.');
	messages.hide();
	expect(messages.current).toBeNull();
});

describe('an answer that comes late', () => {
	beforeEach(() => {
		while (messages.current) messages.hide();
	});

	it('waits, with its Undo, for the end of a later one', () => {
		const asked = messages.stamp();
		messages.show('Later', { undo: () => {} });
		const undo = vi.fn();
		const of = messages.show('Late', { undo, asked });
		expect(messages.current?.text).toBe('Later');
		// How it ended takes its place in the queue.
		messages.follow('Late, in part', { of, undo });
		messages.hide();
		expect(messages.current?.text).toBe('Late, in part');
		messages.undo();
		expect(undo).toHaveBeenCalledOnce();
		messages.hide();
		expect(messages.current).toBeNull();
	});

	it('takes the place of what was there before it, or has no Undo', () => {
		messages.show('Earlier', { undo: () => {} });
		const asked = messages.stamp();
		messages.show('Late', { asked });
		expect(messages.current?.text).toBe('Late');
		messages.show('Later');
		messages.show('Late again', { asked });
		expect(messages.current?.text).toBe('Late again');
	});
});

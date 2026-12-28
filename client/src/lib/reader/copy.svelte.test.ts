import { afterEach, describe, expect, it, vi } from 'vitest';
import { copy } from './copy';

const clipboard = Object.getOwnPropertyDescriptor(Navigator.prototype, 'clipboard');

/** `navigator.clipboard` as given; `undefined` as on an `http:` address. */
function clipboardIs(value: unknown) {
	Object.defineProperty(navigator, 'clipboard', { value, configurable: true });
}

afterEach(() => {
	delete (navigator as { clipboard?: unknown }).clipboard;
	if (clipboard) Object.defineProperty(Navigator.prototype, 'clipboard', clipboard);
	vi.restoreAllMocks();
	document.body.replaceChildren();
});

function button() {
	const one = document.createElement('button');
	document.body.append(one);
	return one;
}

/** What `execCommand('copy')` would take, then answers `taken`. */
function command(taken: boolean | Error) {
	const seen: string[] = [];
	vi.spyOn(document, 'execCommand').mockImplementation(() => {
		const field = document.querySelector('textarea')!;
		seen.push(field.value.slice(field.selectionStart, field.selectionEnd));
		if (taken instanceof Error) throw taken;
		return taken;
	});
	return seen;
}

describe('copy', () => {
	it('uses the clipboard of the browser', async () => {
		const writeText = vi.fn().mockResolvedValue(undefined);
		clipboardIs({ writeText });
		const seen = command(true);
		expect(await copy('https://example.org/a', button())).toBe(true);
		expect(writeText).toHaveBeenCalledExactlyOnceWith('https://example.org/a');
		expect(seen).toEqual([]);
	});

	it.each([
		['there is none', undefined],
		['it refuses', { writeText: () => Promise.reject(new Error('refused')) }]
	])('goes through a hidden field when %s', async (_, value) => {
		clipboardIs(value);
		const seen = command(true);
		const from = button();
		expect(await copy('https://example.org/a', from)).toBe(true);
		expect(seen).toEqual(['https://example.org/a']);
		expect(document.querySelector('textarea')).toBeNull();
		expect(document.activeElement).toBe(from);
	});

	it.each([false, new Error('blocked')])('says that it failed: %o', async (taken) => {
		clipboardIs(undefined);
		command(taken);
		expect(await copy('x', button())).toBe(false);
		expect(document.querySelector('textarea')).toBeNull();
	});
});

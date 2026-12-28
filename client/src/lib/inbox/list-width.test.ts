import { afterEach, describe, expect, it, vi } from 'vitest';
import { clampWidth, loadWidth, saveWidth, WIDTH } from './list-width';

const KEY = 'unified-mailbox.list-width';

/** Node has no storage: one that holds what it is given. */
function storage(stored: string | null) {
	const values = new Map(stored === null ? [] : [[KEY, stored]]);
	vi.stubGlobal('localStorage', {
		getItem: (key: string) => values.get(key) ?? null,
		setItem: (key: string, value: string) => void values.set(key, value)
	});
	return values;
}

afterEach(() => vi.unstubAllGlobals());

describe('clampWidth', () => {
	it.each([
		[410, 1100, 410],
		[320, 1100, 320],
		[319, 1100, 320],
		[550, 1100, 550],
		[551, 1100, 550],
		// Half of an odd window, in whole pixels.
		[900, 1101, 550],
		[410.6, 1100, 411],
		// Too narrow for both limits: the list stays readable.
		[410, 500, 320]
	])('takes %d in a window of %d as %d', (width, window, expected) => {
		expect(clampWidth(width, window)).toBe(expected);
	});
});

describe('the stored width', () => {
	it('is the usual one when there is none', () => {
		storage(null);
		expect(loadWidth()).toBe(WIDTH.usual);
		expect(WIDTH).toEqual({ usual: 410, min: 320 });
	});

	it('comes back once saved', () => {
		const values = storage(null);
		saveWidth(512);
		expect(values.get(KEY)).toBe('512');
		expect(loadWidth()).toBe(512);
	});

	it.each(['wide', '', '0', '-40', 'Infinity', '400px'])('ignores %o', (stored) => {
		storage(stored);
		expect(loadWidth()).toBe(WIDTH.usual);
	});

	it('does without a storage that throws', () => {
		const refuse = () => {
			throw new DOMException('refused', 'SecurityError');
		};
		vi.stubGlobal('localStorage', { getItem: refuse, setItem: refuse });
		expect(loadWidth()).toBe(WIDTH.usual);
		expect(() => saveWidth(500)).not.toThrow();
	});
});

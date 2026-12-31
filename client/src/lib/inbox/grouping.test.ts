import { afterEach, describe, expect, it, vi } from 'vitest';
import { loadGrouped, saveGrouped } from './grouping';

const KEY = 'unified-mailbox.grouped';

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

describe('grouping by conversation', () => {
	it.each([null, 'false', '', '1', 'yes'])('is off with %o stored', (stored) => {
		storage(stored);
		expect(loadGrouped()).toBe(false);
	});

	it('comes back once chosen, and leaves once refused', () => {
		const values = storage(null);
		saveGrouped(true);
		expect(values.get(KEY)).toBe('true');
		expect(loadGrouped()).toBe(true);
		saveGrouped(false);
		expect(loadGrouped()).toBe(false);
	});

	it('does without a storage that throws', () => {
		const refuse = () => {
			throw new DOMException('refused', 'SecurityError');
		};
		vi.stubGlobal('localStorage', { getItem: refuse, setItem: refuse });
		expect(loadGrouped()).toBe(false);
		expect(() => saveGrouped(true)).not.toThrow();
	});
});

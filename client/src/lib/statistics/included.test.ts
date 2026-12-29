import { afterEach, expect, it, vi } from 'vitest';
import { loadIncluded, saveIncluded } from './included';

afterEach(() => vi.unstubAllGlobals());

it('is kept, and is off at first', () => {
	const kept = new Map<string, string>();
	vi.stubGlobal('localStorage', {
		getItem: (key: string) => kept.get(key) ?? null,
		setItem: (key: string, value: string) => kept.set(key, value),
		removeItem: (key: string) => kept.delete(key)
	});
	expect(loadIncluded()).toBe(false);
	saveIncluded(true);
	expect(loadIncluded()).toBe(true);
	saveIncluded(false);
	expect(loadIncluded()).toBe(false);
});

it('is off without storage, which breaks nothing', () => {
	const refuse = () => {
		throw new Error('refused');
	};
	vi.stubGlobal('localStorage', { getItem: refuse, setItem: refuse, removeItem: refuse });
	expect(() => saveIncluded(true)).not.toThrow();
	expect(loadIncluded()).toBe(false);
});

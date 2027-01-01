import { expect, it, vi } from 'vitest';
import type { components } from '../api/schema';

vi.mock('../api/app', () => ({ api: {} }));

it('follows a resync on a device without storage', async () => {
	const refuse = vi.fn(() => {
		throw new DOMException('denied', 'SecurityError');
	});
	vi.stubGlobal('localStorage', { getItem: refuse, setItem: refuse, removeItem: refuse });
	const { resync } = await import('./resync.svelte');
	const job = { id: 5, kind: 'resync', status: 'running' } as components['schemas']['JobDto'];
	resync.apply(job);
	expect(resync.job).toEqual(job);
	expect(refuse).toHaveBeenCalledTimes(2);
	vi.unstubAllGlobals();
});

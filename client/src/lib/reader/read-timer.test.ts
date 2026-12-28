import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { READ_MS, readTimer } from './read-timer';

let visibility: 'visible' | 'hidden';
let listeners: Set<() => void>;

beforeEach(() => {
	vi.useFakeTimers();
	visibility = 'visible';
	listeners = new Set();
	vi.stubGlobal('document', {
		get visibilityState() {
			return visibility;
		},
		addEventListener: (_: string, run: () => void) => listeners.add(run),
		removeEventListener: (_: string, run: () => void) => listeners.delete(run)
	});
});
afterEach(() => {
	vi.useRealTimers();
	vi.unstubAllGlobals();
});

function turn(to: 'visible' | 'hidden') {
	visibility = to;
	for (const run of listeners) run();
}

describe('readTimer', () => {
	it('calls once, after 1.5 s of visible page', () => {
		const done = vi.fn();
		readTimer(done);
		vi.advanceTimersByTime(1499);
		expect(done).not.toHaveBeenCalled();
		vi.advanceTimersByTime(1);
		expect(done).toHaveBeenCalledTimes(1);
		turn('hidden');
		turn('visible');
		vi.advanceTimersByTime(5000);
		expect(done).toHaveBeenCalledTimes(1);
		expect(listeners.size).toBe(0);
		expect(READ_MS).toBe(1500);
	});

	it('stops while the page is hidden, then goes on', () => {
		const done = vi.fn();
		readTimer(done);
		vi.advanceTimersByTime(1000);
		turn('hidden');
		vi.advanceTimersByTime(60_000);
		expect(done).not.toHaveBeenCalled();
		turn('visible');
		vi.advanceTimersByTime(499);
		expect(done).not.toHaveBeenCalled();
		vi.advanceTimersByTime(1);
		expect(done).toHaveBeenCalledTimes(1);
	});

	it('waits for the page to show when it starts hidden', () => {
		visibility = 'hidden';
		const done = vi.fn();
		readTimer(done);
		vi.advanceTimersByTime(5000);
		expect(done).not.toHaveBeenCalled();
		turn('visible');
		turn('visible');
		vi.advanceTimersByTime(1500);
		expect(done).toHaveBeenCalledTimes(1);
	});

	it('can be cancelled', () => {
		const done = vi.fn();
		const cancel = readTimer(done);
		cancel();
		turn('visible');
		vi.advanceTimersByTime(5000);
		expect(done).not.toHaveBeenCalled();
		expect(listeners.size).toBe(0);
	});
});

import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { createPacer } from './pace';

beforeEach(() => void vi.useFakeTimers());
afterEach(() => void vi.useRealTimers());

/** Asked at every frame for `ms`. */
function ask(pacer: ReturnType<typeof createPacer>, ms: number) {
	for (let at = 0; at < ms; at += 16) {
		pacer.ask();
		vi.advanceTimersByTime(16);
	}
}

describe('createPacer', () => {
	it('follows each frame for the first seconds, then four times a second', () => {
		const run = vi.fn();
		const pacer = createPacer(run);
		ask(pacer, 1600);
		expect(run.mock.calls.length).toBeGreaterThan(90);
		ask(pacer, 1600);
		run.mockClear();
		ask(pacer, 10_000);
		expect(run.mock.calls.length).toBeGreaterThan(30);
		expect(run.mock.calls.length).toBeLessThanOrEqual(41);
	});

	it('answers a lone request at once, long after', () => {
		const run = vi.fn();
		const pacer = createPacer(run);
		vi.advanceTimersByTime(60_000);
		pacer.ask();
		pacer.ask();
		vi.advanceTimersByTime(16);
		expect(run).toHaveBeenCalledTimes(1);
		// The next one waits its turn, and is not lost.
		pacer.ask();
		vi.advanceTimersByTime(200);
		expect(run).toHaveBeenCalledTimes(1);
		vi.advanceTimersByTime(50);
		expect(run).toHaveBeenCalledTimes(2);
	});

	it('runs nothing once stopped', () => {
		const run = vi.fn();
		const pacer = createPacer(run);
		pacer.ask();
		pacer.stop();
		vi.advanceTimersByTime(1000);
		expect(run).not.toHaveBeenCalled();
	});
});

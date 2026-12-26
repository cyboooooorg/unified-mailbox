import { describe, expect, it, vi } from 'vitest';
import type { components } from '../api/schema';
import { createRemovals, type Removal } from './removals';

type Job = components['schemas']['JobDto'];

const EMAIL = 'ann@example.com';
const ACCOUNT = { id: 3, email: EMAIL };

function job(over: Partial<Job> = {}): Job {
	return {
		id: 1,
		kind: 'account_removal',
		status: 'running',
		done: 0,
		failed: 0,
		total: null,
		error: null,
		created_at: '2026-01-01T00:00:00Z',
		finished_at: null,
		...over
	};
}

/** `answers`: what `GET /jobs/{id}` says, `null` when it cannot be read. */
function setup(...answers: (Job | 'gone' | null)[]) {
	let shown: Removal[] = [];
	const fetchJob = vi.fn(() => Promise.resolve(answers.shift() ?? null));
	const onRemoved = vi.fn();
	const removals = createRemovals({ fetchJob, onChange: (next) => (shown = next), onRemoved });
	return { removals, fetchJob, onRemoved, shown: () => shown };
}

const running = (over: Partial<Removal> = {}): Removal => ({
	jobId: 1,
	accountId: 3,
	email: EMAIL,
	failed: false,
	done: 0,
	total: null,
	...over
});

describe('createRemovals', () => {
	it('follows the progress of a removal, then says that it ended', async () => {
		const t = setup(job());
		await t.removals.start(1, ACCOUNT);
		expect(t.shown()).toEqual([running()]);
		t.removals.apply(job({ done: 1000, total: 5400 }));
		expect(t.shown()).toEqual([running({ done: 1000, total: 5400 })]);
		t.removals.apply(job({ status: 'succeeded', done: 5400, total: 5400 }));
		expect(t.shown()).toEqual([]);
		expect(t.onRemoved).toHaveBeenCalledExactlyOnceWith(EMAIL);
	});

	it('notices a job that ended before the answer to the removal', async () => {
		const t = setup(job({ status: 'succeeded' }));
		t.removals.apply(job());
		t.removals.apply(job({ status: 'succeeded' }));
		expect(t.onRemoved).not.toHaveBeenCalled();
		await t.removals.start(1, ACCOUNT);
		expect(t.shown()).toEqual([]);
		expect(t.onRemoved).toHaveBeenCalledExactlyOnceWith(EMAIL);
	});

	it('names a job already seen without its address', async () => {
		// The job cannot be read: what the event said stays.
		const t = setup(null);
		t.removals.apply(job({ done: 10, total: 20 }));
		expect(t.shown()).toEqual([running({ accountId: null, email: null, done: 10, total: 20 })]);
		await t.removals.start(1, ACCOUNT);
		expect(t.shown()).toEqual([running({ done: 10, total: 20 })]);
	});

	it('keeps a failed removal on screen', async () => {
		const t = setup(job());
		await t.removals.start(1, ACCOUNT);
		t.removals.apply(job({ status: 'failed', error: 'storage_error' }));
		expect(t.shown()).toEqual([running({ failed: true })]);
		expect(t.onRemoved).not.toHaveBeenCalled();
	});

	it('drops an interrupted job: the server runs another one', async () => {
		const t = setup(job());
		await t.removals.start(1, ACCOUNT);
		t.removals.apply(job({ status: 'interrupted' }));
		t.removals.apply(job({ id: 2 }));
		expect(t.shown()).toEqual([running({ jobId: 2, accountId: null, email: null })]);
		expect(t.onRemoved).not.toHaveBeenCalled();
	});

	it('learns on a reconnection what it missed', async () => {
		const t = setup(job(), job({ status: 'succeeded' }));
		await t.removals.start(1, ACCOUNT);
		await t.removals.refresh();
		expect(t.shown()).toEqual([]);
		expect(t.onRemoved).toHaveBeenCalledOnce();
	});

	it('waits when the job cannot be read, and forgets one that no longer exists', async () => {
		const t = setup(null, null, 'gone');
		await t.removals.start(1, ACCOUNT);
		await t.removals.refresh();
		expect(t.shown()).toEqual([running()]);
		await t.removals.refresh();
		expect(t.shown()).toEqual([]);
		expect(t.onRemoved).not.toHaveBeenCalled();
	});

	it('does not ask again about a failed removal', async () => {
		const t = setup(job({ status: 'failed' }));
		await t.removals.start(1, ACCOUNT);
		await t.removals.refresh();
		expect(t.fetchJob).toHaveBeenCalledOnce();
		expect(t.shown()).toEqual([running({ failed: true })]);
	});

	it('ignores an answer that arrives after the end', async () => {
		let answer: (job: Job) => void = () => {};
		const t = setup();
		t.fetchJob.mockImplementationOnce(() => new Promise((resolve) => (answer = resolve)));
		const started = t.removals.start(1, ACCOUNT);
		t.removals.apply(job({ status: 'succeeded' }));
		answer(job());
		await started;
		expect(t.shown()).toEqual([]);
		expect(t.onRemoved).toHaveBeenCalledOnce();
	});

	it('shows the removals another device started, and says nothing when they end', () => {
		const t = setup();
		t.removals.running([job({ id: 4 }), job({ id: 5, kind: 'history_index' })]);
		expect(t.shown()).toEqual([running({ jobId: 4, accountId: null, email: null })]);
		t.removals.apply(job({ id: 4, status: 'succeeded' }));
		expect(t.shown()).toEqual([]);
		expect(t.onRemoved).not.toHaveBeenCalled();
	});

	// A list loaded before the end may arrive after it.
	it('does not bring back a job that ended', async () => {
		const t = setup(job());
		await t.removals.start(1, ACCOUNT);
		t.removals.apply(job({ status: 'succeeded' }));
		t.removals.running([job()]);
		expect(t.shown()).toEqual([]);
	});

	it('does not bring back a failed job to running with an older answer', async () => {
		let answer: (job: Job) => void = () => {};
		const t = setup();
		t.fetchJob.mockImplementationOnce(() => new Promise((resolve) => (answer = resolve)));
		const started = t.removals.start(1, ACCOUNT);
		t.removals.apply(job({ status: 'failed' }));
		answer(job());
		await started;
		expect(t.shown()).toEqual([running({ failed: true })]);
	});

	it('forgets a failed removal when asked', async () => {
		const t = setup(job({ status: 'failed' }));
		await t.removals.start(1, ACCOUNT);
		t.removals.dismiss(1);
		expect(t.shown()).toEqual([]);
	});

	it('ignores the end of a removal it never saw', () => {
		const t = setup();
		for (const status of ['succeeded', 'failed', 'interrupted'] as const) {
			t.removals.apply(job({ status }));
		}
		expect(t.shown()).toEqual([]);
		expect(t.onRemoved).not.toHaveBeenCalled();
	});

	it('keeps the progress of the events over an older list', () => {
		const t = setup();
		t.removals.apply(job({ done: 10, total: 20 }));
		t.removals.running([job({ done: 5, total: 20 })]);
		expect(t.shown()).toMatchObject([{ done: 10 }]);
	});

	it('ignores the other jobs', () => {
		const t = setup();
		t.removals.apply(job({ kind: 'history_index' }));
		expect(t.shown()).toEqual([]);
	});
});

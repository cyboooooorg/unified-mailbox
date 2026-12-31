import { beforeEach, describe, expect, it, vi } from 'vitest';
import type { components } from '../api/schema';
import { createResync } from './resync';

type Job = components['schemas']['JobDto'];

const job = (over: Partial<Job> = {}): Job => ({
	id: 5,
	kind: 'resync',
	status: 'running',
	done: 0,
	failed: 0,
	total: 3,
	error: null,
	created_at: '2026-12-31T09:00:00Z',
	finished_at: null,
	...over
});

let stored: number | null;
beforeEach(() => {
	stored = null;
});

/** `answers`: what `GET /jobs/{id}` says, `null` when it cannot be read. */
function setup(...answers: (Job | 'gone' | null)[]) {
	let shown: Job | null = null;
	const fetchJob = vi.fn((id: number) => {
		void id;
		return Promise.resolve(answers.shift() ?? null);
	});
	const resync = createResync({
		fetchJob,
		onChange: (next) => (shown = next),
		stored: { get: () => stored, set: (id) => (stored = id) }
	});
	return { resync, fetchJob, shown: () => shown };
}

describe('createResync', () => {
	it('follows the job it asked for to its end, and remembers it', async () => {
		const t = setup(job());
		await t.resync.start(5);
		expect(t.shown()).toEqual(job());
		expect(stored).toBe(5);
		t.resync.apply(job({ done: 1 }));
		expect(t.shown()?.done).toBe(1);
		t.resync.apply(job({ status: 'succeeded', done: 3 }));
		expect(t.shown()?.status).toBe('succeeded');
		expect(stored).toBe(5);
	});

	it('follows the job of another device', () => {
		const t = setup();
		t.resync.running([job({ id: 4, kind: 'mails_read' }), job({ id: 7 })]);
		expect(t.shown()?.id).toBe(7);
		expect(stored).toBe(7);
	});

	it('leaves the other kinds of jobs alone', () => {
		const t = setup();
		t.resync.apply(job({ kind: 'account_removal' }));
		expect(t.shown()).toBeNull();
	});

	it('keeps the newest: an older one that ends later does not come back', async () => {
		const t = setup(job({ id: 6 }));
		t.resync.apply(job());
		await t.resync.start(6);
		t.resync.apply(job({ status: 'succeeded' }));
		t.resync.running([job(), job({ id: 6 })]);
		expect(t.shown()?.id).toBe(6);
	});

	it('follows a new one after the end of another', () => {
		const t = setup();
		t.resync.apply(job({ status: 'succeeded' }));
		t.resync.apply(job({ id: 6 }));
		expect(t.shown()).toEqual(job({ id: 6 }));
	});

	it('follows the job it asked for even with a lower id: the server has a new database', async () => {
		stored = 50;
		const t = setup(job());
		await t.resync.start(5);
		expect(t.shown()?.id).toBe(5);
		expect(stored).toBe(5);
	});

	it('does not go back to running from a list loaded before the end', () => {
		const t = setup();
		t.resync.apply(job({ status: 'succeeded' }));
		t.resync.running([job()]);
		expect(t.shown()?.status).toBe('succeeded');
	});

	it('does not go back to running from an answer older than the end', async () => {
		const t = setup(job());
		const asked = t.resync.start(5);
		t.resync.apply(job({ status: 'succeeded' }));
		await asked;
		expect(t.shown()?.status).toBe('succeeded');
	});

	it('shows the last result again after a reload', async () => {
		stored = 5;
		const t = setup(job({ status: 'succeeded' }));
		await t.resync.refresh();
		expect(t.fetchJob).toHaveBeenCalledExactlyOnceWith(5);
		expect(t.shown()?.status).toBe('succeeded');
	});

	it('finds the end that a cut of the stream hid', async () => {
		const t = setup(job({ status: 'succeeded' }));
		t.resync.apply(job());
		await t.resync.refresh();
		expect(t.shown()?.status).toBe('succeeded');
	});

	it('forgets a job that the server no longer knows', async () => {
		const t = setup('gone');
		t.resync.apply(job());
		await t.resync.refresh();
		expect(t.shown()).toBeNull();
		expect(stored).toBeNull();
	});

	it('keeps a newer job that came while the last one was asked for', async () => {
		stored = 5;
		const t = setup('gone');
		const asked = t.resync.refresh();
		t.resync.apply(job({ id: 6 }));
		await asked;
		expect(t.shown()?.id).toBe(6);
		expect(stored).toBe(6);
	});

	it('accepts a lower id once the job is forgotten: the server has a new database', async () => {
		stored = 50;
		const t = setup('gone');
		await t.resync.refresh();
		t.resync.apply(job());
		expect(t.shown()?.id).toBe(5);
	});

	it('keeps what it shows when the job cannot be read', async () => {
		const t = setup(null);
		t.resync.apply(job());
		await t.resync.refresh();
		expect(t.shown()?.id).toBe(5);
		expect(stored).toBe(5);
	});

	it('asks for nothing when it knows no job', async () => {
		const t = setup();
		await t.resync.refresh();
		expect(t.fetchJob).not.toHaveBeenCalled();
	});
});

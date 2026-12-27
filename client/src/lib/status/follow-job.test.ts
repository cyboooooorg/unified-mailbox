import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import type { components } from '../api/schema';
import { followJob, JOB_POLL_MS } from './follow-job';

type Job = components['schemas']['JobDto'];
type Listener = { onConnect(): void; onEvent(event: components['schemas']['EventDto']): void };

const job = (status: Job['status'], id = 7) => ({ id, kind: 'mails_read', status }) as Job;

function setup() {
	const listeners = new Set<Listener>();
	const hub = {
		subscribe(listener: Listener) {
			listeners.add(listener);
			return () => listeners.delete(listener);
		}
	};
	const fetchJob = vi.fn<(id: number) => Promise<Job | 'gone' | null>>();
	fetchJob.mockResolvedValue(job('running'));
	const say = (one: Job) => listeners.forEach((l) => l.onEvent({ type: 'job', job: one }));
	return { listeners, hub, fetchJob, say };
}

beforeEach(() => void vi.useFakeTimers());
afterEach(() => void vi.useRealTimers());

it('ends with the event of the job, not with that of another', async () => {
	const { hub, fetchJob, say, listeners } = setup();
	const end = vi.fn();
	void followJob(7, hub, fetchJob).then(end);
	say(job('succeeded', 8));
	say(job('running'));
	await vi.advanceTimersByTimeAsync(0);
	expect(end).not.toHaveBeenCalled();
	say(job('succeeded'));
	await vi.advanceTimersByTimeAsync(JOB_POLL_MS * 2);
	expect(end).toHaveBeenCalledExactlyOnceWith(job('succeeded'));
	expect(listeners.size).toBe(0);
	expect(fetchJob).toHaveBeenCalledTimes(1);
});

it('sees a job that ended before it listened', async () => {
	const { hub, fetchJob } = setup();
	fetchJob.mockResolvedValue(job('failed'));
	expect(await followJob(7, hub, fetchJob)).toEqual(job('failed'));
});

it('looks again after a missed end, or a stream that comes back', async () => {
	const { hub, fetchJob, listeners } = setup();
	const end = vi.fn();
	void followJob(7, hub, fetchJob).then(end);
	await vi.advanceTimersByTimeAsync(0);
	fetchJob.mockResolvedValueOnce(null);
	await vi.advanceTimersByTimeAsync(JOB_POLL_MS);
	expect(end).not.toHaveBeenCalled();
	fetchJob.mockResolvedValueOnce(job('succeeded'));
	listeners.forEach((l) => l.onConnect());
	await vi.advanceTimersByTimeAsync(0);
	expect(end).toHaveBeenCalledWith(job('succeeded'));
});

it('gives up on a job that is gone', async () => {
	const { hub, fetchJob } = setup();
	fetchJob.mockResolvedValue('gone');
	expect(await followJob(7, hub, fetchJob)).toBeNull();
});

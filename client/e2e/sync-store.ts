import type { components } from '../src/lib/api/schema';

type Schemas = components['schemas'];

/** The pause, a full resync that waits for `end`, and mails gone from the first account. */
export function fakeSync(
	accounts: Schemas['AccountsDto'],
	waiting: number,
	suspended: boolean,
	publish: (event: Schemas['EventDto']) => void
) {
	let paused = false;
	let job: Schemas['JobDto'] | null = null;
	let prune: Schemas['PruneStateDto'] | null = suspended
		? {
				status: 'suspended',
				at: '2026-01-05T09:00:00Z',
				kept: 1100,
				missing: 240,
				removed: 0,
				waiting: 0,
				accepted: null,
				total: 0
			}
		: null;
	const status = (): Schemas['SyncStatusDto'] => ({
		paused,
		running: false,
		next_sync_at: paused ? null : new Date(Date.now() + 5 * 60_000).toISOString(),
		waiting
	});
	return {
		accounts: (): [number, unknown] => [
			200,
			{
				...accounts,
				accounts: accounts.accounts.map((one, at) => (at === 0 && prune ? { ...one, prune } : one))
			} satisfies Schemas['AccountsDto']
		],
		status: (): [number, unknown] => [200, status()],
		pause: (body: Schemas['SyncPausedDto']): [number, unknown] => {
			paused = body.paused;
			publish({ type: 'sync_changed' });
			return [200, status()];
		},
		resync: (body: Schemas['ResyncRequest']): [number, unknown] => {
			if (body.confirm_prune && prune) prune = { ...prune, accepted: prune.missing };
			job = {
				id: (job?.id ?? 300) + 1,
				kind: 'resync',
				status: 'running',
				done: 0,
				failed: 0,
				total: accounts.accounts.length,
				error: null,
				created_at: new Date().toISOString(),
				finished_at: null
			};
			return [202, { job_id: job.id }];
		},
		jobs: (): [number, unknown] => [200, job?.status === 'running' ? [job] : []],
		job: (id: number): [number, unknown] | null => (job?.id === id ? [200, job] : null),
		/** One account more is done. */
		step(): void {
			if (!job) return;
			job = { ...job, done: job.done + 1 };
			publish({ type: 'job', job });
		},
		/** The resync ends. What the user confirmed is marked gone, and waits for 12 hours. */
		end(counters: Record<string, number>, failed = 0): void {
			if (!job) return;
			if (prune && prune.accepted !== null) {
				prune = { ...prune, status: 'done', waiting: prune.missing };
			}
			job = {
				...job,
				status: 'succeeded',
				done: accounts.accounts.length - failed,
				failed,
				counters,
				finished_at: new Date().toISOString()
			};
			publish({ type: 'job', job });
		}
	};
}

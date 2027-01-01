import type { components } from '../src/lib/api/schema';

type Schemas = components['schemas'];

/**
 * The pause, a full resync that waits for `end`, mails gone from the first account, and the import
 * of its history, which waits for `read` and `imported`.
 */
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
	let enabled = false;
	let pass: Schemas['JobDto'] | null = null;
	let history: Schemas['HistoryDto'] = {
		running: false,
		job_id: null,
		indexed: 0,
		last_run_at: null,
		done_at: null,
		next_run_at: null,
		error: null
	};
	const first = (): Schemas['AccountDto'] => ({
		...accounts.accounts[0],
		prune,
		history_enabled: enabled,
		history
	});
	const endPass = (over: Partial<Schemas['HistoryDto']>) => {
		if (!pass) return;
		const ended = { ...pass, status: 'succeeded' as const, finished_at: new Date().toISOString() };
		pass = null;
		history = { ...history, running: false, job_id: null, ...over };
		publish({ type: 'job', job: ended });
		publish({ type: 'accounts_changed' });
	};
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
				accounts: accounts.accounts.map((one, at) => (at === 0 ? first() : one))
			} satisfies Schemas['AccountsDto']
		],
		history: (body: Schemas['HistoryRequest']): [number, unknown] => {
			enabled = body.enabled;
			if (!enabled) endPass({});
			else if (!pass) {
				pass = {
					id: 400,
					kind: 'history_index',
					status: 'running',
					done: 0,
					failed: 0,
					total: null,
					error: null,
					created_at: new Date().toISOString(),
					finished_at: null
				};
				history = { ...history, running: true, job_id: pass.id, error: null };
				publish({ type: 'job', job: pass });
			}
			if (!enabled) history = { ...history, next_run_at: null };
			publish({ type: 'accounts_changed' });
			return [200, first()];
		},
		/** The import has read `done` mails. */
		read(done: number, total: number): void {
			if (!pass) return;
			pass = { ...pass, done, total };
			publish({ type: 'job', job: pass });
		},
		/** The import ends. */
		imported(indexed: number, error: Schemas['HistoryDto']['error'] = null): void {
			const now = Date.now();
			endPass({
				indexed,
				error,
				done_at: new Date(now).toISOString(),
				next_run_at: new Date(now + 24 * 3_600_000).toISOString()
			});
		},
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
		jobs: (): [number, unknown] => [200, [job, pass].filter((one) => one?.status === 'running')],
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
				done: accounts.accounts.length,
				failed,
				counters,
				finished_at: new Date().toISOString()
			};
			publish({ type: 'job', job });
		}
	};
}

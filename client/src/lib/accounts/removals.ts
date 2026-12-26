import type { components } from '../api/schema';

type Job = components['schemas']['JobDto'];

const KIND = 'account_removal';

export interface Removal {
	jobId: number;
	/** `null`, as `email`, when this app did not ask for it: a job does not say which account it removes. */
	accountId: number | null;
	email: string | null;
	failed: boolean;
	done: number;
	total: number | null;
}

export interface RemovalDeps {
	/** `gone` when the job no longer exists, `null` when it cannot be read. */
	fetchJob(id: number): Promise<Job | 'gone' | null>;
	onChange(removals: Removal[]): void;
	/** A removal this app asked for has ended. */
	onRemoved(email: string): void;
}

/** Follows the removals to their end, from the `job` events and, when one may be missed, `GET`. */
export function createRemovals(deps: RemovalDeps) {
	let removals: Removal[] = [];
	/** The jobs that ended: a list loaded before may still hold them. */
	const ended = new Set<number>();

	const set = (next: Removal[]) => {
		removals = next;
		deps.onChange(removals);
	};
	const find = (id: number) => removals.find((removal) => removal.jobId === id);
	const drop = (id: number) => set(removals.filter((removal) => removal.jobId !== id));
	const put = (next: Removal) =>
		set(
			find(next.jobId)
				? removals.map((removal) => (removal.jobId === next.jobId ? next : removal))
				: [...removals, next]
		);

	function apply(job: Job): void {
		if (job.kind !== KIND) return;
		const known = find(job.id);
		if (job.status !== 'running') ended.add(job.id);
		if (job.status === 'running' || (job.status === 'failed' && known)) {
			put({
				jobId: job.id,
				accountId: known?.accountId ?? null,
				email: known?.email ?? null,
				failed: job.status === 'failed',
				done: job.done,
				total: job.total
			});
		} else if (known) {
			// `interrupted`: the server restarted, and removes the account in another job.
			drop(job.id);
			if (job.status === 'succeeded' && known.email !== null) deps.onRemoved(known.email);
		}
	}

	async function check(id: number): Promise<void> {
		const job = await deps.fetchJob(id);
		// An event may have ended it meanwhile.
		if (!job || find(id)?.failed !== false) return;
		if (job === 'gone') drop(id);
		else apply(job);
	}

	return {
		apply,
		/** The running jobs, just loaded: those of another device, or from before a reload. */
		running(jobs: Job[]): void {
			for (const job of jobs) if (!find(job.id) && !ended.has(job.id)) apply(job);
		},
		/** The server accepted a removal. Its job may already have ended: asks. */
		start(jobId: number, account: { id: number; email: string }): Promise<void> {
			const known = find(jobId);
			put({
				...(known ?? { jobId, failed: false, done: 0, total: null }),
				accountId: account.id,
				email: account.email
			});
			return check(jobId);
		},
		/** Takes a failed one off the screen: nothing says when the server ends it (#211). */
		dismiss: drop,
		/** After a cut of the event stream, which may have hidden an end. */
		async refresh(): Promise<void> {
			await Promise.all(
				removals.filter((removal) => !removal.failed).map((removal) => check(removal.jobId))
			);
		}
	};
}

import type { components } from '../api/schema';

type Job = components['schemas']['JobDto'];

export const RESYNC_KIND = 'resync';

export interface ResyncDeps {
	/** `gone` when the job no longer exists, `null` when it cannot be read. */
	fetchJob(id: number): Promise<Job | 'gone' | null>;
	onChange(job: Job | null): void;
	/** The id of the last one, kept on this device. */
	stored: { get(): number | null; set(id: number | null): void };
}

/** Follows the newest full resync, whichever device asked for it, and keeps its result. */
export function createResync(deps: ResyncDeps) {
	let shown: Job | null = null;
	/** The newest known: the ids grow. */
	let newest = deps.stored.get();

	function apply(job: Job): void {
		if (job.kind !== RESYNC_KIND || (newest !== null && job.id < newest)) return;
		// A list or an answer from before its end.
		if (shown?.id === job.id && shown.status !== 'running' && job.status === 'running') return;
		if (newest !== job.id) deps.stored.set(job.id);
		newest = job.id;
		shown = job;
		deps.onChange(shown);
	}

	/** After a cut of the event stream or a reload, which may have hidden an end. */
	async function refresh(): Promise<void> {
		const id = newest;
		if (id === null) return;
		const job = await deps.fetchJob(id);
		if (!job || newest !== id) return;
		if (job !== 'gone') return apply(job);
		newest = null;
		shown = null;
		deps.stored.set(null);
		deps.onChange(null);
	}

	return {
		apply,
		refresh,
		/** The running jobs, just loaded. */
		running: (jobs: Job[]): void => jobs.forEach(apply),
		/** The server accepted a resync: the job may be new, or one that has not started yet. */
		start(id: number): Promise<void> {
			// Lower than the last one: the server has a new database.
			newest = id;
			deps.stored.set(id);
			return refresh();
		}
	};
}

import type { components } from '../api/schema';

type Job = components['schemas']['JobDto'];

/** What a part of the page shows: the last good data, and whether the last load failed. */
export interface Loaded<T> {
	data: T | null;
	failed: boolean;
}

/** Loads a list; `null` (or a throw) means the load failed. */
export type Fetcher<T> = () => Promise<T[] | null>;

/** A request has no end of its own: after this, the load failed. */
const LOAD_MS = 15_000;

/** What `load` gives, or `null` when it takes too long. */
export async function inTime<T>(load: Promise<T | null>): Promise<T | null> {
	let timer: ReturnType<typeof setTimeout> | undefined;
	const late = new Promise<null>((done) => (timer = setTimeout(() => done(null), LOAD_MS)));
	try {
		return await Promise.race([load, late]);
	} finally {
		clearTimeout(timer);
	}
}

async function attempt<T>(fetcher: () => Promise<T | null>): Promise<T | null> {
	try {
		return (await fetcher()) ?? null;
	} catch {
		return null;
	}
}

/** `job` event applied to a list: a running job is replaced or added, any other is removed. */
function applyJob(jobs: Job[], job: Job): Job[] {
	if (job.status !== 'running') return jobs.filter((known) => known.id !== job.id);
	return jobs.some((known) => known.id === job.id)
		? jobs.map((known) => (known.id === job.id ? job : known))
		: [...jobs, job];
}

/**
 * The running jobs, kept right while a load and the event stream race (they
 * are separate connections): a response older than the latest request is
 * dropped, and the events received while a load was in flight are replayed
 * onto its result.
 */
export function createJobSync(fetchJobs: Fetcher<Job>, onChange: (state: Loaded<Job[]>) => void) {
	let state: Loaded<Job[]> = { data: null, failed: false };
	let latest = 0;
	// For each load in flight, the events that arrived since it started.
	const inFlight = new Map<number, Job[]>();

	const set = (next: Loaded<Job[]>) => {
		state = next;
		onChange(state);
	};

	return {
		state: () => state,
		/** A `job` event. */
		apply(job: Job) {
			for (const missed of inFlight.values()) missed.push(job);
			set({ ...state, data: applyJob(state.data ?? [], job) });
		},
		async load() {
			const id = ++latest;
			const missed: Job[] = [];
			inFlight.set(id, missed);
			const jobs = await attempt(fetchJobs);
			inFlight.delete(id);
			if (id !== latest) return;
			if (!jobs) return set({ ...state, failed: true });
			set({ data: missed.reduce(applyJob, jobs), failed: false });
		}
	};
}

/**
 * Something loaded whole. A response older than the latest request is dropped;
 * a change received while a load is in flight may be missing from its result,
 * so it triggers one more load once that one is done.
 */
export function createReloadSync<T>(
	fetcher: () => Promise<T | null>,
	onChange: (state: Loaded<T>) => void
) {
	let state: Loaded<T> = { data: null, failed: false };
	let latest = 0;
	let inFlight = 0;
	let stale = false;

	const set = (next: Loaded<T>) => {
		state = next;
		onChange(state);
	};

	async function load(): Promise<void> {
		const id = ++latest;
		inFlight++;
		const data = await attempt(fetcher);
		inFlight--;
		if (id === latest) set(data ? { data, failed: false } : { ...state, failed: true });
		// An older request may end last: the change announced meanwhile counts all the same.
		if (stale && (id === latest || inFlight === 0)) {
			stale = false;
			return load();
		}
	}

	return {
		state: () => state,
		load,
		/** An event said that it changed. */
		changed() {
			if (inFlight > 0) stale = true;
			else void load();
		}
	};
}

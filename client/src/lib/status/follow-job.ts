import type { components } from '../api/schema';
import type { EventHub } from '../events/hub.svelte';

type Job = components['schemas']['JobDto'];

/** Between two looks at a job, whose last event may have been missed. */
export const JOB_POLL_MS = 5000;

/**
 * Resolves once the job has ended, from its `job` events, and from `fetchJob` for an end
 * that came before this listened or while the stream was cut. `null`: the job is gone.
 */
export function followJob(
	id: number,
	hub: Pick<EventHub, 'subscribe'>,
	fetchJob: (id: number) => Promise<Job | 'gone' | null>
): Promise<Job | null> {
	return new Promise((resolve) => {
		let timer: ReturnType<typeof setTimeout> | undefined;
		let ended = false;
		const end = (job: Job | null) => {
			if (ended) return;
			ended = true;
			clearTimeout(timer);
			leave();
			resolve(job);
		};
		const look = async () => {
			clearTimeout(timer);
			const job = await fetchJob(id).catch(() => null);
			if (ended) return;
			if (job === 'gone') return end(null);
			if (job && job.status !== 'running') return end(job);
			clearTimeout(timer);
			timer = setTimeout(() => void look(), JOB_POLL_MS);
		};
		const leave = hub.subscribe({
			onConnect: () => void look(),
			onEvent: (event) => {
				if (event.type === 'job' && event.job.id === id && event.job.status !== 'running') {
					end(event.job);
				}
			}
		});
		void look();
	});
}

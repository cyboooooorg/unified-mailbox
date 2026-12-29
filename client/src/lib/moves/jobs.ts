/** The jobs that move mails, for every screen. */
import { api } from '../api/app';
import { session } from '../auth/session.svelte';
import { events } from '../events/hub.svelte';
import { followJob } from '../status/follow-job';
import type { MoveTarget } from './moves';

async function fetchJob(id: number) {
	// Nobody left to tell, and a request without a token would undo a new pairing.
	if (!session.signedIn) return 'gone';
	const { data, response } = await api.GET('/api/v1/jobs/{id}', { params: { path: { id } } });
	return data ?? ([401, 404].includes(response.status) ? 'gone' : null);
}

export const jobEnd = (id: number) => followJob(id, events, fetchJob);

/** The id of the job; `null` when it did not start. */
export async function startMove(ids: number[], to: MoveTarget): Promise<number | null> {
	const { data } = await api.POST('/api/v1/mails/move', { body: { ids, to } });
	return data?.job_id ?? null;
}

export async function startUndo(job_id: number): Promise<number | null> {
	const { data } = await api.POST('/api/v1/mails/moves/{job_id}/undo', {
		params: { path: { job_id } }
	});
	return data?.job_id ?? null;
}

export interface MoveEnd {
	failed: number;
	/** Left where they are: the move does not apply to them, whatever the screen knew. */
	skipped: number;
}

/** `null` when nobody can say. */
export async function moveEnd(id: number): Promise<MoveEnd | null> {
	const job = await jobEnd(id);
	if (job?.status !== 'succeeded') return null;
	return { failed: job.failed, skipped: job.counters?.skipped ?? 0 };
}

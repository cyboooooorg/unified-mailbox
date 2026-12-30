/** The requests that move, lock and correct mails and mute conversations, and their jobs. */
import { api } from '../api/app';
import type { components } from '../api/schema';
import { session } from '../auth/session.svelte';
import { events } from '../events/hub.svelte';
import { followJob } from '../status/follow-job';
import type { Locked } from './locks';
import type { MoveTarget } from './moves';
import type { Muted } from './mutes';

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

/** `null` when the server refused. */
export async function lockOne(id: number, locked: boolean): Promise<Locked | null> {
	const { data } = await api.PUT('/api/v1/mails/{id}/lock', {
		params: { path: { id } },
		body: { locked }
	});
	if (!data) return null;
	return {
		failed: 0,
		waiting: Number(data.mailbox === 'waiting'),
		unsupported: Number(data.mailbox === 'unsupported')
	};
}

/** The same for several: the server holds every lock before it gives the id of the job. */
export async function lockMany(ids: number[], locked: boolean): Promise<Locked | null> {
	const { data } = await api.POST('/api/v1/mails/lock', { body: { ids, locked } });
	if (!data) return null;
	const job = await jobEnd(data.job_id);
	// A job that stopped leaves the rest to the next sync.
	if (job && job.status !== 'succeeded') return { failed: 0, waiting: ids.length, unsupported: 0 };
	return {
		failed: job?.failed ?? 0,
		waiting: job?.counters?.waiting ?? 0,
		unsupported: job?.counters?.unsupported ?? 0
	};
}

/** Mutes or unmutes the conversation of a mail; `null` when the server refused. */
export async function muteOne(
	id: number,
	muted: boolean
): Promise<Muted | 'no_conversation' | null> {
	const { data, error } = await api.PUT('/api/v1/mails/{id}/mute', {
		params: { path: { id } },
		body: { muted }
	});
	if (data) return { job: data.job_id, archiving: data.archiving };
	return error?.error.code === 'no_conversation' ? 'no_conversation' : null;
}

/**
 * Gives the mail a tag, and answers what it had: sending that back undoes it. `null` when the
 * server or the mailbox refused.
 */
export async function correctTag(
	id: number,
	body: components['schemas']['CorrectTagRequest']
): Promise<components['schemas']['TagBeforeDto'] | null> {
	const { data } = await api.PUT('/api/v1/mails/{id}/tag', { params: { path: { id } }, body });
	return data?.before ?? null;
}

/** `false` when the server refused. */
export async function flagPhishing(id: number, phishing: boolean): Promise<boolean> {
	const { response } = await api.PUT('/api/v1/mails/{id}/phishing', {
		params: { path: { id } },
		body: { phishing }
	});
	return response.ok;
}

/** As `confirmSpam`, for the statistics. */
export async function leaveOut(ids: number[], leftOut: boolean): Promise<number[] | null> {
	const body = { ids, left_out: leftOut };
	const { data } = await api.POST('/api/v1/mails/leave-out', { body });
	return data?.changed ?? null;
}

/** The most mails one request may settle. */
const SETTLE_MAX = 1000;

/**
 * Settles mails and the earlier ones of their conversations, or takes it back for these
 * alone. The mails that changed, more than those asked for; `null` when the server refused.
 */
export async function settle(ids: number[], settled: boolean): Promise<number[] | null> {
	const changed: number[] = [];
	for (let at = 0; at < ids.length; at += SETTLE_MAX) {
		const body = { ids: ids.slice(at, at + SETTLE_MAX), settled };
		const { data } = await api.POST('/api/v1/mails/settle', { body });
		if (!data) return null;
		changed.push(...data.changed);
	}
	return changed;
}

/** The mails that changed; `null` when the server refused. */
export async function confirmSpam(ids: number[], confirmed: boolean): Promise<number[] | null> {
	const { data } = await api.POST('/api/v1/mails/confirm-spam', { body: { ids, confirmed } });
	return data?.changed ?? null;
}

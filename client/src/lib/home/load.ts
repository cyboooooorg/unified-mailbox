import type { api } from '../api/app';
import type { components } from '../api/schema';
import { toQuery, type Filters } from '../inbox/filters';
import { homeFilters, type HomeFilters } from './numbers';

type Schemas = components['schemas'];

/** The mails shown under the sentence. */
export const SHOWN = 5;

/** The newest mails of a list, and how many it holds. */
export interface Part {
	total: number;
	mails: Schemas['MailDto'][];
}

export interface HomeData {
	/** When it was asked for: "today" and "yesterday" are those of then. */
	at: Date;
	accounts: Schemas['AccountDto'][];
	tags: Schemas['TagDto'][];
	sync: Schemas['SyncStatusDto'];
	/** The end of Claude's pause. */
	pausedUntil: string | null;
	filters: HomeFilters;
	attention: Part;
	toReply: Part;
	unanswered: Part;
	toRead: number;
	sorted: Schemas['MailCountsDto'];
	spam: number;
	phishing: number;
	failed: number;
}

/** Everything Home shows, or `null`: half of it could say that nothing is left. */
export async function loadHome(client: typeof api, at: Date): Promise<HomeData | null> {
	const { data: tags } = await client.GET('/api/v1/tags');
	if (!tags) return null;
	const filters = homeFilters(tags.map((tag) => tag.key));

	const counts = async (wanted: Filters | null): Promise<Schemas['MailCountsDto'] | null> => {
		if (!wanted) return { total: 0, tags: [] };
		const query = toQuery(wanted, at);
		return (await client.GET('/api/v1/mails/counts', { params: { query } })).data ?? null;
	};
	const newest = async (wanted: Filters | null): Promise<Part | null> => {
		if (!wanted) return { mails: [], total: 0 };
		const query = { ...toQuery(wanted, at), limit: SHOWN };
		const { data } = await client.GET('/api/v1/mails', { params: { query } });
		return data ? { mails: data.items, total: data.total } : null;
	};

	const [
		accounts,
		sync,
		classifier,
		attention,
		toRead,
		sorted,
		spam,
		phishing,
		failed,
		toReply,
		unanswered
	] = await Promise.all([
		client.GET('/api/v1/accounts').then(({ data }) => data),
		client.GET('/api/v1/sync').then(({ data }) => data),
		client.GET('/api/v1/classifier/status').then(({ data }) => data),
		newest(filters.attention),
		counts(filters.toRead),
		counts(filters.sorted),
		counts(filters.spam),
		counts(filters.phishing),
		counts(filters.failed),
		newest(filters.toReply),
		newest(filters.unanswered)
	]);
	if (!accounts || !sync || !classifier) return null;
	if (!attention || !toRead || !sorted || !spam || !phishing || !failed) return null;
	if (!toReply || !unanswered) return null;
	return {
		at,
		accounts: accounts.accounts,
		tags,
		sync,
		pausedUntil: classifier.paused_until ?? null,
		filters,
		attention,
		toReply,
		unanswered,
		toRead: toRead.total,
		sorted,
		spam: spam.total,
		phishing: phishing.total,
		failed: failed.total
	};
}

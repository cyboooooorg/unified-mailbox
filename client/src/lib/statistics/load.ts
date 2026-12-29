import type { api } from '../api/app';
import type { components } from '../api/schema';
import { toQuery, type Filters, type InStatistics } from '../inbox/filters';
import { lastDays, numbers, SENDERS } from './numbers';

type Schemas = components['schemas'];
type Counts = Schemas['MailCountsDto'];

export interface StatisticsData {
	/** When it was asked for: the days are those of then. */
	at: Date;
	accounts: Schemas['AccountDto'][];
	/** The unread mails of the inbox of each account, in the order of `accounts`. */
	unread: number[];
	tags: Schemas['TagDto'][];
	/** Oldest first, today last. */
	days: { day: string; counts: Counts }[];
	sorted: number;
	spam: number;
	phishing: number;
	senders: Schemas['SenderCountDto'][];
	/** The mails left out of the statistics in the last 30 days, included here or not. */
	leftOut: number;
	/** What the links of the received mails and of the senders ask for. */
	only: InStatistics | null;
	claude: Schemas['ClassifierStatusDto'];
}

/**
 * Everything the page shows, or `null`: a number that is missing is not a 0. `included`: with
 * the mails left out of the statistics.
 */
export async function loadStatistics(
	client: typeof api,
	at: Date,
	included: boolean
): Promise<StatisticsData | null> {
	const counted = included ? null : 'counted';
	const counts = async (wanted: Filters): Promise<Counts | null> => {
		const query = toQuery(wanted, at);
		return (await client.GET('/api/v1/mails/counts', { params: { query } })).data ?? null;
	};
	const senders = async () => {
		const query = { ...toQuery(numbers.month(counted), at), limit: SENDERS };
		return (await client.GET('/api/v1/mails/senders', { params: { query } })).data?.senders;
	};

	const { data: known } = await client.GET('/api/v1/accounts');
	if (!known) return null;
	const { accounts } = known;
	const days = lastDays(at);
	const [tags, claude, top, sorted, spam, phishing, leftOut, received, unread] = await Promise.all([
		client.GET('/api/v1/tags').then(({ data }) => data),
		client.GET('/api/v1/classifier/status').then(({ data }) => data),
		senders(),
		counts(numbers.sorted),
		counts(numbers.spam),
		counts(numbers.phishing),
		counts(numbers.month('left-out')),
		Promise.all(days.map((day) => counts(numbers.received(day, counted)))),
		Promise.all(accounts.map(({ id }) => counts(numbers.unread(id))))
	]);
	if (!tags || !claude || !top || !sorted || !spam || !phishing || !leftOut) return null;
	if (!received.every((one) => one !== null) || !unread.every((one) => one !== null)) return null;
	return {
		at,
		accounts,
		unread: unread.map(({ total }) => total),
		tags,
		days: received.map((one, at) => ({ day: days[at], counts: one })),
		sorted: sorted.total,
		spam: spam.total,
		phishing: phishing.total,
		senders: top,
		leftOut: leftOut.total,
		// With none left out, the filter would say nothing: the links stay without it.
		only: leftOut.total > 0 ? counted : null,
		claude
	};
}

/** The mails of all these days together, most mails first, those without a tag last. */
export function together(days: StatisticsData['days']): Counts {
	const byTag = new Map<string | null, number>();
	for (const { counts } of days) {
		for (const { tag, count } of counts.tags) {
			byTag.set(tag ?? null, (byTag.get(tag ?? null) ?? 0) + count);
		}
	}
	return {
		total: days.reduce((sum, { counts }) => sum + counts.total, 0),
		tags: [...byTag]
			.map(([tag, count]) => ({ tag, count }))
			.sort(
				(a, b) =>
					Number(a.tag === null) - Number(b.tag === null) ||
					b.count - a.count ||
					(a.tag! < b.tag! ? -1 : 1)
			)
	};
}

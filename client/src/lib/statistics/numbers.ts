import { START, type Filters, type InStatistics } from '../inbox/filters';
import { UNREAD } from '../home/numbers';

/** The days of the chart, today included. */
const DAYS = 7;
/** How many senders are named. */
export const SENDERS = 10;

const EVERYWHERE: Filters = { ...START, places: [] };
const SET_ASIDE: Filters = { ...START, places: ['inbox', 'junk'], period: { last: '7d' } };

const two = (value: number) => String(value).padStart(2, '0');

/** The last seven days of the device, `YYYY-MM-DD`, today last. */
export function lastDays(now: Date): string[] {
	return Array.from({ length: DAYS }, (_, at) => {
		// By the calendar: a day may last 23 or 25 hours.
		const day = new Date(now.getFullYear(), now.getMonth(), now.getDate() - (DAYS - 1 - at));
		return `${day.getFullYear()}-${two(day.getMonth() + 1)}-${two(day.getDate())}`;
	});
}

/**
 * The filters of each number of the page. As on Home, the request that counts and the link
 * that opens the list both come from them, so the list holds what was counted.
 * `only`: which mails, for what the user left out of the statistics; the other numbers have
 * them all.
 */
export const numbers = {
	/** One day of the chart, or all of them. */
	received: (day: string | null, only: InStatistics | null = null): Filters => ({
		...EVERYWHERE,
		statistics: only,
		period: day === null ? { last: '7d' } : { from: day, to: day }
	}),
	/** The same with one tag, or with none (`null`). */
	receivedAs: (
		day: string | null,
		tag: string | null,
		only: InStatistics | null = null
	): Filters => ({
		...numbers.received(day, only),
		...(tag === null ? { untagged: true } : { tags: [tag] })
	}),
	unread: (account: number): Filters => ({ ...UNREAD, accounts: [account] }),
	sorted: { ...EVERYWHERE, states: ['tagged'], period: { last: '30d' } } as Filters,
	spam: { ...SET_ASIDE, tags: ['spam'] },
	phishing: { ...SET_ASIDE, states: ['phishing'] } as Filters,
	month: (only: InStatistics | null = null): Filters => ({
		...EVERYWHERE,
		statistics: only,
		period: { last: '30d' }
	}),
	from: (sender: string, only: InStatistics | null = null): Filters => ({
		...numbers.month(only),
		sender
	})
};

import type { operations } from '../api/schema';

/** What `GET /mails` takes. */
export type MailQuery = NonNullable<operations['list_mails']['parameters']['query']>;

/** The places every account has, in the order of the panel. */
export const PLACES = ['inbox', 'archive', 'junk', 'sent', 'trash'] as const;
export type Place = (typeof PLACES)[number];

export const STATES = [
	'unread',
	'to_reply',
	'waiting',
	'locked',
	'muted',
	'gone',
	'phishing',
	'tagged',
	'sort_failed'
] as const;
export type MailState = (typeof STATES)[number];

/** Whole days of the device, today included. */
export const RELATIVE_DAYS = { today: 1, '2d': 2, '7d': 7, '30d': 30 } as const;
export type RelativePeriod = keyof typeof RELATIVE_DAYS;

/** `from` and `to` are days, `YYYY-MM-DD`, both included. */
export type Period = { last: RelativePeriod } | { from: string | null; to: string | null };

/** Which mails, for what the user left out of the statistics. */
export const STATISTICS = ['counted', 'left-out'] as const;
export type InStatistics = (typeof STATISTICS)[number];

export interface Folder {
	account: number;
	path: string;
}

export interface Filters {
	/** No place and no folder: everywhere but the trash, the sent mails and the junk. */
	places: Place[];
	/** Add to the places; subfolders are included. */
	folders: Folder[];
	states: MailState[];
	/** Keys of tags. */
	tags: string[];
	/** The mails without a tag, which add to those of the tags. */
	untagged: boolean;
	accounts: number[];
	/** One address, in lower case. */
	sender: string | null;
	/** Each a part of a sender's name or address; they widen, together with `sender`. */
	from: string[];
	/** Each a text searched in the mails; they narrow. */
	text: string[];
	/** `null`: the mails counted and those left out. */
	statistics: InStatistics | null;
	period: Period | null;
	/** What the user wants; see `hidesSpam`. */
	spamHidden: boolean;
}

/** The two starting chips. */
export const START: Filters = {
	places: ['inbox'],
	folders: [],
	states: [],
	tags: [],
	untagged: false,
	accounts: [],
	sender: null,
	from: [],
	text: [],
	statistics: null,
	period: null,
	spamHidden: true
};

/** Spam is shown while it is asked for, and hidden again after. */
export const hidesSpam = (filters: Filters): boolean =>
	filters.spamHidden &&
	!filters.places.includes('junk') &&
	!filters.tags.includes('spam') &&
	!filters.states.includes('phishing');

export const isEverywhere = (filters: Filters): boolean =>
	filters.places.length === 0 && filters.folders.length === 0;

export const isStart = (filters: Filters): boolean => toSearch(filters) === '';

/** A mail is to reply in the inbox, and waits for a reply out of it: never both. */
const OPPOSITE: Partial<Record<MailState, MailState>> = {
	to_reply: 'waiting',
	waiting: 'to_reply'
};

/** The inbox and nothing else, as at the start. */
export const isInboxAlone = ({ places, folders }: Filters): boolean =>
	places.length === 1 && places[0] === 'inbox' && folders.length === 0;

/** The filters once a state is chosen, or no longer. */
export function withState(filters: Filters, state: MailState, on: boolean): Filters {
	const states = filters.states.filter((one) => one !== state && !(on && one === OPPOSITE[state]));
	if (!on) return { ...filters, states };
	const next = { ...filters, states: [...states, state] };
	// No mail of the inbox waits for a reply.
	return state === 'waiting' && isInboxAlone(filters) ? { ...next, places: [] } : next;
}

const includes = <T extends string>(list: readonly T[], value: string): value is T =>
	(list as readonly string[]).includes(value);

const unique = <T>(values: T[]): T[] => [...new Set(values)];

/** What a key of a tag looks like: anything else is a mistake in the URL. */
const TAG_KEY = /^(?!unknown$)(?=.{1,30}$)[a-z0-9]+(-[a-z0-9]+)*$/;

const positive = (value: string): number | null => {
	const id = /^[1-9]\d{0,14}$/.test(value) ? Number(value) : null;
	return id;
};

/** What the server takes for an address. */
function parseSender(value: string | null): string | null {
	const address = value?.trim().toLowerCase() ?? '';
	return /^[^\s@]+@[^\s@]+$/.test(address) ? address : null;
}

/** How many texts, and how many senders, the server searches at once. */
export const SEARCH_MAX = 10;
/** The characters of one of them. */
export const SEARCH_CHARS = 200;

export const tidy = (text: string): string => text.trim().replace(/\s+/g, ' ');
/** The server finds nothing without a letter or a digit, and refuses it. */
export const hasWord = (text: string): boolean => /[\p{L}\p{N}]/u.test(text);
export const isTooLong = (text: string): boolean => [...text].length > SEARCH_CHARS;

/** What the server takes of the texts of a URL. */
const parseTexts = (values: string[]): string[] =>
	unique(values.map(tidy).filter((text) => hasWord(text) && !isTooLong(text))).slice(0, SEARCH_MAX);

function parseFolder(value: string): Folder | null {
	const at = value.indexOf(':');
	const account = positive(value.slice(0, Math.max(at, 0)));
	const path = value.slice(at + 1);
	if (account === null || !path.split('/').every((level) => level.trim() !== '')) return null;
	return { account, path };
}

/** The local midnight a day starts at; `null` for a day that does not exist. */
export function startOfDay(day: string): Date | null {
	const parts = /^(\d{4})-(\d{2})-(\d{2})$/.exec(day);
	if (!parts) return null;
	const [year, month, date] = parts.slice(1).map(Number);
	const start = new Date(year, month - 1, date);
	// 31 February becomes a day of March, and the year 0026 the year 1926.
	return start.getFullYear() === year && start.getMonth() === month - 1 && start.getDate() === date
		? start
		: null;
}

/**
 * The days once one is typed in a date field. A browser says `change` at each digit of a
 * year being typed (0002, 0020…): a date that makes no sense yet waits for the field to be
 * left (`wait`), and is dropped if it still does not (`revert`).
 */
export function typedDay(
	chosen: { from: string | null; to: string | null },
	end: 'from' | 'to',
	day: string,
	left: boolean
): { from: string | null; to: string | null } | 'same' | 'wait' | 'revert' {
	if (day === (chosen[end] ?? '')) return 'same';
	const period = { ...chosen, [end]: day || null };
	const plausible = day === '' ? left : day >= '1970';
	const ordered = !period.from || !period.to || period.from <= period.to;
	if (!plausible || (!ordered && !left)) return left ? 'revert' : 'wait';
	return period;
}

function parsePeriod(search: URLSearchParams): Period | null {
	const last = search.get('date');
	if (last !== null && Object.hasOwn(RELATIVE_DAYS, last)) return { last: last as RelativePeriod };
	const day = (name: string) => {
		const value = search.get(name);
		return value !== null && startOfDay(value) ? value : null;
	};
	const from = day('from');
	const to = day('to');
	if (from === null && to === null) return null;
	return from !== null && to !== null && from > to ? { from: to, to: from } : { from, to };
}

/** Reads the filters of a URL. What is not valid is ignored: it gives no chip. */
export function parseFilters(search: URLSearchParams): Filters {
	const scope = search.getAll('in');
	const places = PLACES.filter((place) => scope.includes(place));
	const folders = search.getAll('folder').map(parseFolder);
	const asksForNoPlace = scope.includes('everywhere') || scope.includes('folders');
	return {
		places: places.length > 0 || asksForNoPlace ? places : [...START.places],
		folders: folders.filter(
			(folder, index): folder is Folder =>
				folder !== null && folders.findIndex((other) => sameFolder(other, folder)) === index
		),
		states: STATES.filter((state) => search.getAll('is').includes(state)).filter(
			(state, _, all) => state !== 'waiting' || !all.includes('to_reply')
		),
		tags: unique(search.getAll('tag').filter((key) => TAG_KEY.test(key))),
		untagged: search.get('untagged') === '1',
		accounts: unique(
			search
				.getAll('account')
				.map(positive)
				.filter((id) => id !== null)
		),
		sender: parseSender(search.get('sender')),
		from: parseTexts(search.getAll('by')),
		text: parseTexts(search.getAll('q')),
		statistics: STATISTICS.find((one) => one === search.get('statistics')) ?? null,
		period: parsePeriod(search),
		spamHidden: search.get('spam') !== 'shown'
	};
}

export const sameFolder = (a: Folder | null, b: Folder | null): boolean =>
	a?.account === b?.account && a?.path === b?.path;

/** The query string, `?` included; empty for the two starting chips. */
export function toSearch(filters: Filters): string {
	const search = new URLSearchParams();
	const { places, folders, period } = filters;
	for (const text of filters.text) search.append('q', text);
	// `from` is a date.
	for (const text of filters.from) search.append('by', text);
	if (places.length === 0) search.set('in', folders.length > 0 ? 'folders' : 'everywhere');
	else if (places.length > 1 || places[0] !== 'inbox') {
		for (const place of PLACES) if (includes(places, place)) search.append('in', place);
	}
	for (const { account, path } of folders) search.append('folder', `${account}:${path}`);
	for (const state of STATES) if (filters.states.includes(state)) search.append('is', state);
	for (const tag of filters.tags) search.append('tag', tag);
	if (filters.untagged) search.set('untagged', '1');
	for (const account of filters.accounts) search.append('account', String(account));
	if (filters.sender) search.set('sender', filters.sender);
	if (filters.statistics) search.set('statistics', filters.statistics);
	if (period && 'last' in period) search.set('date', period.last);
	else if (period) {
		if (period.from) search.set('from', period.from);
		if (period.to) search.set('to', period.to);
	}
	if (!filters.spamHidden) search.set('spam', 'shown');
	const query = search.toString();
	return query === '' ? '' : `?${query}`;
}

/**
 * The query string of the list of the mails of one tag. The filters cannot say
 * "everywhere but the trash": the junk and the sent mails are places to name, and
 * naming places leaves the folders of the user out. So spam is looked for in the
 * inbox, the archive and the junk, and any other tag everywhere but the junk.
 */
export function tagSearch(key: string): string {
	const places: Place[] = key === 'spam' ? ['inbox', 'archive', 'junk'] : [];
	// Phishing filed under the tag counts too.
	return toSearch({ ...START, places, tags: [key], spamHidden: key === 'spam' });
}

/** The parameters of the API; the days are those of the device at `now`. */
export function toQuery(filters: Filters, now: Date): MailQuery {
	const query: MailQuery = {};
	if (filters.places.length > 0) query.location = filters.places;
	if (filters.folders.length > 0) {
		query.folder = filters.folders.map(({ account, path }) => `${account}:${path}`);
	}
	for (const state of filters.states) query[state] = true;
	if (filters.tags.length > 0) query.tag = filters.tags;
	if (filters.untagged) query.untagged = true;
	if (filters.accounts.length > 0) query.account_id = filters.accounts;
	if (filters.sender) query.sender = filters.sender;
	if (filters.from.length > 0) query.from = filters.from;
	if (filters.text.length > 0) query.text = filters.text;
	if (filters.statistics) query.left_out = filters.statistics === 'left-out';
	if (hidesSpam(filters)) query.hide_spam = true;
	const { period } = filters;
	if (period && 'last' in period) {
		const days = RELATIVE_DAYS[period.last];
		query.since = new Date(
			now.getFullYear(),
			now.getMonth(),
			now.getDate() - days + 1
		).toISOString();
	} else if (period) {
		const from = period.from && startOfDay(period.from);
		const to = period.to && startOfDay(period.to);
		if (from) query.since = from.toISOString();
		// The last day is included: a day may last 23 or 25 hours.
		if (to) {
			query.until = new Date(to.getFullYear(), to.getMonth(), to.getDate() + 1).toISOString();
		}
	}
	return query;
}

/** One chip, and the filters once it is removed (`null`: it has no cross). */
export type Chip = { without: Filters | null } & (
	| { kind: 'everywhere' }
	| { kind: 'place'; place: Place }
	| { kind: 'folder'; folder: Folder }
	| { kind: 'spam_hidden' }
	| { kind: 'state'; state: MailState }
	| { kind: 'tag'; key: string }
	| { kind: 'untagged' }
	| { kind: 'account'; id: number }
	| { kind: 'sender'; address: string }
	| { kind: 'from'; text: string }
	| { kind: 'text'; text: string }
	| { kind: 'statistics'; statistics: InStatistics }
	| { kind: 'period'; period: Period }
);

/** Whether a chip is there from the start: the inbox, and the spam hidden. */
export const isStarting = (chip: Chip): boolean =>
	chip.kind === 'spam_hidden' || (chip.kind === 'place' && chip.place === 'inbox');

const drop = <T>(list: T[], item: T): T[] => list.filter((other) => other !== item);

/** Everything that decides the list, always in the same order. */
export function chipsOf(filters: Filters): Chip[] {
	const chips: Chip[] = [];
	const without = (change: Partial<Filters>): Filters => ({ ...filters, ...change });
	if (isEverywhere(filters)) chips.push({ kind: 'everywhere', without: null });
	for (const place of filters.places) {
		chips.push({ kind: 'place', place, without: without({ places: drop(filters.places, place) }) });
	}
	for (const folder of filters.folders) {
		const folders = drop(filters.folders, folder);
		chips.push({ kind: 'folder', folder, without: without({ folders }) });
	}
	if (hidesSpam(filters)) {
		chips.push({ kind: 'spam_hidden', without: without({ spamHidden: false }) });
	}
	for (const state of filters.states) {
		chips.push({ kind: 'state', state, without: without({ states: drop(filters.states, state) }) });
	}
	for (const key of filters.tags) {
		chips.push({ kind: 'tag', key, without: without({ tags: drop(filters.tags, key) }) });
	}
	if (filters.untagged) chips.push({ kind: 'untagged', without: without({ untagged: false }) });
	for (const id of filters.accounts) {
		const accounts = drop(filters.accounts, id);
		chips.push({ kind: 'account', id, without: without({ accounts }) });
	}
	if (filters.sender) {
		chips.push({
			kind: 'sender',
			address: filters.sender,
			without: without({ sender: null })
		});
	}
	for (const text of filters.from) {
		chips.push({ kind: 'from', text, without: without({ from: drop(filters.from, text) }) });
	}
	for (const text of filters.text) {
		chips.push({ kind: 'text', text, without: without({ text: drop(filters.text, text) }) });
	}
	if (filters.statistics) {
		const { statistics } = filters;
		chips.push({ kind: 'statistics', statistics, without: without({ statistics: null }) });
	}
	if (filters.period) {
		chips.push({ kind: 'period', period: filters.period, without: without({ period: null }) });
	}
	return chips;
}

/** A folder of the panel. */
export interface FolderNode {
	path: string;
	name: string;
	depth: number;
}

/** The tree of one account, flat, each parent before its subfolders. */
export function folderTree(paths: string[]): FolderNode[] {
	const all = new Set<string>();
	for (const path of paths) {
		const levels = path.split('/');
		for (let depth = 1; depth <= levels.length; depth++) all.add(levels.slice(0, depth).join('/'));
	}
	const compare = new Intl.Collator(undefined, { sensitivity: 'base', numeric: true }).compare;
	const byLevel = (a: string[], b: string[]): number => {
		for (let at = 0; at < Math.min(a.length, b.length); at++) {
			const order = compare(a[at], b[at]) || (a[at] < b[at] ? -1 : a[at] > b[at] ? 1 : 0);
			if (order !== 0) return order;
		}
		return a.length - b.length;
	};
	return [...all]
		.map((path) => path.split('/'))
		.sort(byLevel)
		.map((levels) => ({
			path: levels.join('/'),
			name: levels[levels.length - 1],
			depth: levels.length - 1
		}));
}

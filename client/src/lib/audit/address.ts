/** The filters of the audit log, from and to the address, and the query of `GET /audit`. */
import type { components, operations } from '../api/schema';
import { startOfDay } from '../inbox/filters';

export type AuditQuery = NonNullable<operations['list_audit']['parameters']['query']>;
export type Resource = components['schemas']['ResourceDto'];
type ActorKind = components['schemas']['ActorKindDto'];

export const PAGE_SIZE = 50;
/** The longest search the server takes, in characters. */
export const QUERY_CHARS = 200;

export const WHO = ['you', 'claude', 'mailboxes', 'server', 'all'] as const;
export type Who = (typeof WHO)[number];

/** `rule` is never written: it has no choice of its own. */
const ACTORS: Record<Who, ActorKind | null> = {
	you: 'device',
	claude: 'claude',
	mailboxes: 'mailbox',
	server: 'system',
	all: null
};

/** In the order of the choice. A resource added to the contract does not compile until here. */
const RESOURCE_ORDER: Record<Resource, number> = {
	mail: 0,
	tag: 1,
	account: 2,
	device: 3,
	pairing_code: 4,
	trusted_sender: 5,
	setting: 6,
	audit: 7
};
export const RESOURCES = (Object.keys(RESOURCE_ORDER) as Resource[]).sort(
	(a, b) => RESOURCE_ORDER[a] - RESOURCE_ORDER[b]
);

export interface AuditFilters {
	who: Who;
	q: string;
	resource: Resource | null;
	account: number | null;
	/** Days of the device, `YYYY-MM-DD`, both included. */
	from: string | null;
	to: string | null;
}

export const START: AuditFilters = {
	who: 'you',
	q: '',
	resource: null,
	account: null,
	from: null,
	to: null
};

const day = (value: string | null): string | null => (value && startOfDay(value) ? value : null);

/** What is not valid is ignored. */
export function parseAudit(search: URLSearchParams): AuditFilters {
	const q = search.get('q')?.trim() ?? '';
	const resource = search.get('resource');
	const account = search.get('account') ?? '';
	const from = day(search.get('from'));
	const to = day(search.get('to'));
	const reversed = from !== null && to !== null && from > to;
	return {
		who: WHO.find((one) => one === search.get('who')) ?? 'you',
		q: [...q].length > QUERY_CHARS ? '' : q,
		resource: RESOURCES.find((one) => one === resource) ?? null,
		account: /^[1-9]\d{0,14}$/.test(account) ? Number(account) : null,
		from: reversed ? to : from,
		to: reversed ? from : to
	};
}

/** The query string, `?` included; empty when nothing is chosen. */
export function toSearch({ who, q, resource, account, from, to }: AuditFilters): string {
	const search = new URLSearchParams();
	if (who !== 'you') search.set('who', who);
	if (q.trim()) search.set('q', q.trim());
	if (resource) search.set('resource', resource);
	if (account !== null) search.set('account', String(account));
	if (from) search.set('from', from);
	if (to) search.set('to', to);
	const text = search.toString();
	return text === '' ? '' : `?${text}`;
}

export function toQuery({ who, q, resource, account, from, to }: AuditFilters): AuditQuery {
	const query: AuditQuery = { limit: PAGE_SIZE };
	const actor = ACTORS[who];
	if (actor) query.actor = actor;
	if (q.trim()) query.q = q.trim();
	if (resource) query.resource = resource;
	if (account !== null) query.account_id = account;
	const since = from && startOfDay(from);
	const last = to && startOfDay(to);
	if (since) query.since = since.toISOString();
	if (last) {
		// `until` is inclusive: the last millisecond of the day, which may last 23 or 25 hours.
		const next = new Date(last.getFullYear(), last.getMonth(), last.getDate() + 1);
		query.until = new Date(next.getTime() - 1).toISOString();
	}
	return query;
}

/** How many of the filters of the panel are set. */
export const filtersSet = ({ resource, account, from, to }: AuditFilters): number =>
	[resource, account, from, to].filter((one) => one !== null).length;

/** Whether something other than the choice of who narrows the log. */
export const isNarrowed = (filters: AuditFilters): boolean =>
	filters.q.trim() !== '' || filtersSet(filters) > 0;

/** The search and the filters cleared; who stays. */
export const cleared = ({ who }: AuditFilters): AuditFilters => ({ ...START, who });

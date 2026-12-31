/** The entries on screen: their pages, the new ones, and the late answers dropped. */
import type { components } from '../api/schema';
import type { AuditQuery } from './address';

export type AuditEntry = components['schemas']['AuditEntryDto'];
type AuditPage = components['schemas']['AuditPageDto'];

/** `null` (or a throw) means that it failed. */
export type FetchPage = (query: AuditQuery) => Promise<AuditPage | null>;

export type AuditLog = ReturnType<typeof createAuditLog>;

export function createAuditLog(fetchPage: FetchPage) {
	let items = $state.raw<AuditEntry[]>([]);
	let next = $state<number | null>(null);
	let loading = $state(false);
	let loaded = $state(false);
	let failed = $state(false);
	let loadingMore = $state(false);
	let moreFailed = $state(false);

	let query: AuditQuery = {};
	/** Goes up when the list starts again: an answer asked for before is dropped. */
	let generation = 0;
	/** The latest read of the newest page. */
	let reads = 0;
	/** The log was said to have grown while the first page was on its way. */
	let missed = false;

	async function attempt(asked: AuditQuery): Promise<AuditPage | null> {
		try {
			return await fetchPage(asked);
		} catch {
			return null;
		}
	}

	/** The list becomes this page: what was asked to follow the old one no longer does. */
	function restart(page: AuditPage) {
		generation++;
		items = page.items;
		next = page.next_before;
		loadingMore = false;
		moreFailed = false;
	}

	async function load(): Promise<void> {
		const asked = ++generation;
		loading = true;
		failed = false;
		missed = false;
		const page = await attempt(query);
		if (asked !== generation) return;
		loading = false;
		if (!page) {
			failed = true;
			return;
		}
		restart(page);
		loaded = true;
		if (missed) await refresh();
	}

	/** Reads the newest page again. An entry never changes: only the new ones are added. */
	async function refresh(): Promise<void> {
		if (loading) {
			missed = true;
			return;
		}
		if (!loaded) return load();
		const asked = generation;
		const read = ++reads;
		const page = await attempt(query);
		// A failure keeps what is shown; the next event reads again.
		if (!page || asked !== generation || read !== reads) return;
		const newest = items[0]?.id;
		if (newest === undefined || !page.items.some(({ id }) => id <= newest)) {
			if (page.items.length > 0) restart(page);
			return;
		}
		const unseen = page.items.filter(({ id }) => id > newest);
		if (unseen.length > 0) items = [...unseen, ...items];
	}

	return {
		get items() {
			return items;
		},
		get hasMore() {
			return next !== null;
		},
		get loading() {
			return loading;
		},
		get loaded() {
			return loaded;
		},
		get failed() {
			return failed;
		},
		get loadingMore() {
			return loadingMore;
		},
		get moreFailed() {
			return moreFailed;
		},
		/** Another filter: the list is emptied and read from the start. */
		open(chosen: AuditQuery): Promise<void> {
			query = chosen;
			items = [];
			next = null;
			loaded = false;
			loadingMore = false;
			moreFailed = false;
			return load();
		},
		retry: load,
		refresh,
		async more(): Promise<void> {
			if (next === null || loadingMore) return;
			const asked = generation;
			loadingMore = true;
			moreFailed = false;
			const page = await attempt({ ...query, before: next });
			if (asked !== generation) return;
			loadingMore = false;
			if (!page) {
				moreFailed = true;
				return;
			}
			items = [...items, ...page.items];
			next = page.next_before;
		}
	};
}

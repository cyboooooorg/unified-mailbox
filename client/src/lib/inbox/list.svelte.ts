/* eslint-disable svelte/prefer-svelte-reactivity -- the maps and sets here are never read by a template */
import type { components } from '../api/schema';
import type { MailQuery } from './filters';

export type Mail = components['schemas']['MailDto'];
type MailPage = components['schemas']['MailPageDto'];

/** The changes the server announces within this time make one refresh. */
export const CHANGES_MS = 800;
/** The most mails one request may mark. */
export const MARK_MAX = 1000;

export interface MailListDeps {
	/** `null` (or a throw) means that it failed. */
	fetchPage(query: MailQuery): Promise<MailPage | null>;
	/** `false` when the mailbox did not take it. */
	markOne(id: number, read: boolean): Promise<boolean>;
	/** How many mails failed, once the job has ended; `null` when all of them may have. */
	markMany(ids: number[], read: boolean): Promise<number | null>;
	/** Whether the list may change under the user: at its top, with nothing selected. */
	mayRefresh(): boolean;
}

/** A mail whose state the server does not know is shown as read. */
export const isUnread = (mail: Mail): boolean => mail.is_read === false;

/** The mails on screen, the pages loaded, and how the list follows the server. */
export function createMailList(deps: MailListDeps) {
	let items = $state.raw<Mail[]>([]);
	let total = $state(0);
	let next = $state<string | null>(null);
	let loading = $state(false);
	let loaded = $state(false);
	let failed = $state(false);
	let loadingMore = $state(false);
	let moreFailed = $state(false);
	let outdated = $state(false);

	let makeQuery: () => MailQuery = () => ({});
	/** That of the pages on screen: the next one must continue them, past midnight too. */
	let query: MailQuery = {};
	let pages = 0;
	/** An answer to anything older than the latest request is dropped. */
	let latest = 0;
	let timer: ReturnType<typeof setTimeout> | undefined;
	/** The read states sent and not yet confirmed: they hold over what the server answers. */
	const sent = new Map<number, { read: boolean; order: number }>();
	let order = 0;

	const attempt = (asked: MailQuery): Promise<MailPage | null> =>
		deps.fetchPage(asked).catch(() => null);

	const withSent = (mails: Mail[]): Mail[] =>
		mails.map((mail) => {
			const change = sent.get(mail.id);
			return change ? { ...mail, is_read: change.read } : mail;
		});

	async function load(): Promise<void> {
		const id = ++latest;
		clearTimeout(timer);
		timer = undefined;
		loading = true;
		loadingMore = false;
		const asked = makeQuery();
		const page = await attempt(asked);
		if (id !== latest) return;
		loading = false;
		failed = page === null;
		if (!page) return;
		query = asked;
		pages = 1;
		items = withSent(page.items);
		total = page.total;
		next = page.next_before;
		loaded = true;
		moreFailed = false;
		outdated = false;
	}

	/** Something changed: whether what is on screen did is not known yet. */
	async function check(): Promise<void> {
		timer = undefined;
		if (outdated || !loaded) return;
		if (pages === 1 && deps.mayRefresh()) return load();
		const id = latest;
		const asked = query;
		const page = await attempt(asked);
		if (id !== latest || !page) return;
		const shown = Math.min(items.length, page.items.length);
		const same = (mails: Mail[]) => JSON.stringify(mails.slice(0, shown));
		outdated = page.total !== total || same(withSent(page.items)) !== same(items);
	}

	const setStates = (states: Map<number, boolean | null>) => {
		items = items.map((mail) => {
			const read = states.get(mail.id);
			return read === undefined ? mail : { ...mail, is_read: read };
		});
	};

	return {
		get items() {
			return items;
		},
		/** How many mails match, on every page. */
		get total() {
			return total;
		},
		get hasMore() {
			return next !== null;
		},
		get loading() {
			return loading;
		},
		/** Whether an answer to the current filters is on screen. */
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
		/** The server has something else to show: `refresh` shows it. */
		get outdated() {
			return outdated;
		},

		/** Shows the mails of other filters; the old ones never stay under the new chips. */
		open(from: () => MailQuery): Promise<void> {
			makeQuery = from;
			items = [];
			total = 0;
			next = null;
			loaded = false;
			outdated = false;
			moreFailed = false;
			return load();
		},
		refresh: load,
		async more(): Promise<void> {
			if (next === null || loadingMore || loading) return;
			const id = latest;
			loadingMore = true;
			const page = await attempt({ ...query, before: next });
			if (id !== latest) return;
			loadingMore = false;
			moreFailed = page === null;
			if (!page) return;
			const known = new Set(items.map((mail) => mail.id));
			items = [...items, ...withSent(page.items).filter((mail) => !known.has(mail.id))];
			total = page.total;
			next = page.next_before;
			pages++;
		},
		/** `mails_changed`, or a stream that comes back and may have missed one. */
		changed(): void {
			timer ??= setTimeout(() => void check(), CHANGES_MS);
		},
		stop(): void {
			clearTimeout(timer);
			latest++;
		},
		/**
		 * Marks mails, at once on screen. Returns how many failed: their state is put back,
		 * or read again when the server does not say which ones they are.
		 */
		async mark(ids: number[], read: boolean): Promise<number> {
			const mine = ++order;
			const before = new Map<number, boolean | null>();
			for (const mail of items) if (ids.includes(mail.id)) before.set(mail.id, mail.is_read);
			for (const id of ids) sent.set(id, { read, order: mine });
			setStates(new Map(ids.map((id) => [id, read])));

			let failures = 0;
			let unknown = false;
			if (ids.length === 1) {
				failures = (await deps.markOne(ids[0], read).catch(() => false)) ? 0 : 1;
			} else {
				for (let at = 0; at < ids.length; at += MARK_MAX) {
					const part = ids.slice(at, at + MARK_MAX);
					const lost = await deps.markMany(part, read).catch(() => null);
					failures += lost ?? part.length;
					if (lost !== null && lost > 0) unknown = true;
				}
			}
			// A later choice on the same mail is not ours to settle.
			const settled = ids.filter((id) => sent.get(id)?.order === mine);
			for (const id of settled) sent.delete(id);
			if (failures === ids.length) {
				setStates(new Map([...before].filter(([id]) => settled.includes(id))));
			} else if (unknown) {
				if (pages === 1) await load();
				else outdated = true;
			} else if (read && query.unread) {
				const gone = new Set(settled);
				const left = items.filter((mail) => !gone.has(mail.id));
				total = Math.max(0, total - (items.length - left.length));
				items = left;
			}
			return failures;
		}
	};
}

export type MailList = ReturnType<typeof createMailList>;

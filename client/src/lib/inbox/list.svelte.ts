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
	/** How many mails failed once the job has ended; `null` when it never started. */
	markMany(ids: number[], read: boolean): Promise<number | 'unknown' | null>;
	/** Whether the list may change under the user: at its top, with nothing selected. */
	mayRefresh(): boolean;
}

/** What became of a choice; `unsure`: some mails may have failed, nobody can say how many. */
export interface Marked {
	failed: number;
	unsure: boolean;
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
	/** The latest look at whether the list is outdated. */
	let checks = 0;
	/** A change was announced while a page was on its way. */
	let missed = false;
	let timer: ReturnType<typeof setTimeout> | undefined;
	/** What the server said, without the choices it has not confirmed. */
	let base: Mail[] = [];
	/** The last choice for each mail that waits for its answer: shown over `base`. */
	const sent = new Map<number, { read: boolean; order: number }>();
	/** The last choice the server took for each mail, and when. */
	const taken = new Map<number, { read: boolean; order: number; at: number }>();
	let order = 0;
	/** Counts the choices taken: a page asked for before one may not know it. */
	let clock = 0;

	/** The open mail, and its last version seen here: it stays while it is open. */
	let held: number | null = null;
	let kept: Mail | null = null;

	const render = () => {
		const chosen = (mail: Mail) => {
			const choice = sent.get(mail.id);
			return choice ? { ...mail, is_read: choice.read } : mail;
		};
		const shown = base.map(chosen);
		const found = base.find((mail) => mail.id === held);
		if (found) kept = found;
		else if (kept) {
			const { id, received_at: at } = kept;
			// Newest first, as the server lists them.
			const after = shown.findIndex(
				(mail) => mail.received_at < at || (mail.received_at === at && mail.id < id)
			);
			shown.splice(after < 0 ? shown.length : after, 0, chosen(kept));
		}
		items = shown;
	};

	/** A page, corrected by the choices the server took while it was on its way. */
	async function attempt(asked: MailQuery): Promise<MailPage | null> {
		const from = clock;
		const page = await deps.fetchPage(asked).catch(() => null);
		if (!page) return null;
		const mails = page.items
			.map((mail) => {
				const choice = taken.get(mail.id);
				return choice && choice.at > from ? { ...mail, is_read: choice.read } : mail;
			})
			.filter((mail) => !asked.unread || mail.is_read === false);
		return { ...page, items: mails, total: page.total - (page.items.length - mails.length) };
	}

	async function load(): Promise<void> {
		const id = ++latest;
		clearTimeout(timer);
		timer = undefined;
		missed = false;
		loading = true;
		loadingMore = false;
		const asked = makeQuery();
		const page = await attempt(asked);
		if (id !== latest) return;
		loading = false;
		failed = page === null;
		if (page) {
			query = asked;
			pages = 1;
			base = page.items;
			render();
			total = page.total;
			next = page.next_before;
			loaded = true;
			moreFailed = false;
			outdated = false;
		}
		if (missed) changed();
	}

	/** `mails_changed`, or a stream that comes back and may have missed one. */
	function changed(): void {
		timer ??= setTimeout(() => void check(), CHANGES_MS);
	}

	/** Something changed: whether what is on screen did is not known yet. */
	async function check(): Promise<void> {
		timer = undefined;
		if (loading) {
			// The answer on its way may be older than the change.
			missed = true;
			return;
		}
		if (outdated) return;
		if (!loaded || (pages === 1 && deps.mayRefresh())) return load();
		const id = latest;
		const mine = ++checks;
		const page = await attempt(query);
		if (id !== latest || mine !== checks || !page) return;
		const shown = Math.min(base.length, page.items.length);
		const start = (mails: Mail[]) => JSON.stringify(mails.slice(0, shown));
		outdated = page.total !== total || start(page.items) !== start(base);
	}

	/** Settles a choice: `true` taken, `false` refused, `null` nobody can say. */
	function settle(ids: number[], read: boolean, mine: number, outcome: boolean | null): void {
		for (const id of ids) if (sent.get(id)?.order === mine) sent.delete(id);
		if (outcome !== false) {
			if (outcome) clock++;
			// An older choice may be answered after a newer one, which holds.
			const won = new Set(ids.filter((id) => (taken.get(id)?.order ?? 0) < mine));
			if (outcome) for (const id of won) taken.set(id, { read, order: mine, at: clock });
			base = base.map((mail) => (won.has(mail.id) ? { ...mail, is_read: read } : mail));
			if (outcome && kept && won.has(kept.id)) kept = { ...kept, is_read: read };
			if (outcome && read && query.unread) {
				const left = base.filter((mail) => !won.has(mail.id) || sent.has(mail.id));
				total = Math.max(0, total - (base.length - left.length));
				base = left;
			}
		}
		render();
	}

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
			base = [];
			kept = null;
			render();
			total = 0;
			next = null;
			loaded = false;
			outdated = false;
			moreFailed = false;
			return load();
		},
		refresh: load,
		/** Keeps the open mail on screen, whatever the server lists; `null` lets it go. */
		hold(id: number | null): void {
			if (id === held) return;
			held = id;
			kept = null;
			render();
		},
		async more(): Promise<void> {
			if (next === null || loadingMore || loading) return;
			const id = latest;
			loadingMore = true;
			const page = await attempt({ ...query, before: next });
			if (id !== latest) return;
			loadingMore = false;
			moreFailed = page === null;
			if (!page) return;
			const known = new Set(base.map((mail) => mail.id));
			base = [...base, ...page.items.filter((mail) => !known.has(mail.id))];
			render();
			total = page.total;
			next = page.next_before;
			pages++;
		},
		changed,
		/** To give `choice` when a request leaves. */
		stamp: (): number => clock,
		/**
		 * Read or unread, as chosen here, when a request that left at `since` cannot know it:
		 * the mailbox has not answered yet, or took it since.
		 */
		choice(id: number, since: number): boolean | undefined {
			const settled = taken.get(id);
			return sent.get(id)?.read ?? (settled && settled.at > since ? settled.read : undefined);
		},
		stop(): void {
			clearTimeout(timer);
			latest++;
		},
		/**
		 * Marks mails, at once on screen. A mail refused is put back; when the server does
		 * not say which ones were, the list is read again, or offered to be.
		 */
		async mark(ids: number[], read: boolean): Promise<Marked> {
			const mine = ++order;
			for (const id of ids) sent.set(id, { read, order: mine });
			render();
			if (ids.length === 1) {
				const ok = await deps.markOne(ids[0], read).catch(() => false);
				settle(ids, read, mine, ok);
				return { failed: ok ? 0 : 1, unsure: false };
			}
			const result: Marked = { failed: 0, unsure: false };
			let reread = false;
			for (let at = 0; at < ids.length; at += MARK_MAX) {
				// Undo came first: what was not sent yet has nothing left to say.
				const part = ids.slice(at, at + MARK_MAX).filter((id) => sent.get(id)?.order === mine);
				if (part.length === 0) continue;
				const lost = await deps.markMany(part, read).catch(() => null);
				if (lost === null) {
					result.failed += part.length;
					settle(part, read, mine, false);
				} else if (lost === 'unknown') {
					result.unsure = reread = true;
					settle(part, read, mine, null);
				} else {
					result.failed += lost;
					const all = lost >= part.length;
					if (lost > 0 && !all) reread = true;
					settle(part, read, mine, lost === 0 ? true : all ? false : null);
				}
			}
			if (reread) {
				if (pages === 1 && deps.mayRefresh()) await load();
				else outdated = true;
			}
			return result;
		}
	};
}

export type MailList = ReturnType<typeof createMailList>;

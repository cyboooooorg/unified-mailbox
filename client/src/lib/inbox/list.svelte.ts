/* eslint-disable svelte/prefer-svelte-reactivity -- the maps and sets here are never read by a template */
import type { components } from '../api/schema';
import type { MoveEnd } from '../moves/jobs';
import { samePlace, type Movable, type Moved, type MoveTarget, type Place } from '../moves/moves';
import type { MailQuery } from './filters';

export type Mail = components['schemas']['MailDto'];
type MailPage = components['schemas']['MailPageDto'];

/** The changes the server announces within this time make one refresh. */
export const CHANGES_MS = 800;
/** The most mails one request may mark, or move. */
export const MARK_MAX = 1000;

export interface MailListDeps {
	/** `null` (or a throw) means that it failed. */
	fetchPage(query: MailQuery): Promise<MailPage | null>;
	/** `false` when the mailbox did not take it. */
	markOne(id: number, read: boolean): Promise<boolean>;
	/** How many mails failed once the job has ended; `null` when it never started. */
	markMany(ids: number[], read: boolean): Promise<number | 'unknown' | null>;
	/** The id of the job; `null` when it did not start. */
	startMove(ids: number[], to: MoveTarget): Promise<number | null>;
	startUndo(job: number): Promise<number | null>;
	/** How the job of a move, or of its undo, ended; `null` when nobody can say. */
	moveEnd(job: number): Promise<MoveEnd | null>;
	/** Whether the list may change under the user: at its top, with nothing selected. */
	mayRefresh(): boolean;
}

/** What became of a choice; `unsure`: some mails may have failed, nobody can say how many. */
export interface Marked {
	failed: number;
	unsure: boolean;
}

/** A move on its way. */
export interface Move {
	/** Once every job has ended; nothing failed when it was undone meanwhile. */
	ended: Promise<Moved>;
	/** Once. The mails are back on screen at once. */
	undo(): Promise<Moved>;
}

/** Whether the filters show the mails of this place, one where a mail can be sent. */
const covers = (query: MailQuery, { location }: Place): boolean =>
	query.location?.length || query.folder?.length
		? (query.location ?? []).some((one) => one === location)
		: location !== 'junk' && location !== 'trash';

/** A mail whose state the server does not know is shown as read. */
export const isUnread = (mail: Mail): boolean => mail.is_read === false;

/** The mails on screen, the pages loaded, and how the list follows the server. */
export function createMailList(deps: MailListDeps) {
	let items = $state.raw<Mail[]>([]);
	/** What the server said, the mails hidden here included. */
	let total = $state(0);
	/** The mails that `total` counts and a move takes out, less those that an undo puts back. */
	let hidden = $state(0);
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

	/** Where the mails moved here are to be, until the server answers. */
	const moving = new Map<number, { place: Place; order: number }>();
	/** Where the server put them, and when. */
	const placed = new Map<number, { place: Place; order: number; at: number }>();
	/** The clock of the request that gave each mail of the list. */
	const listed = new Map<number, number>();
	/** The last move asked for each mail here: its row names the place. */
	const labels = new Map<number, MoveTarget>();
	/** The mails of `base` that had left when the server gave `total`. */
	let uncounted = new Set<number>();
	/** `total` came while mails were moving: it may count some of them or not. */
	let uncertain = false;
	/** The list, by its request, that waits for the moves to end before it is compared. */
	let waiting = -1;

	/** Where the mail is, when an answer to a request that left at `since` cannot know it. */
	const placeSince = (id: number, since: number): Place | undefined => {
		const known = placed.get(id);
		return moving.get(id)?.place ?? (known && known.at > since ? known.place : undefined);
	};
	/** Where it is, and whether it is still in the list. */
	const locate = (mail: Mail, since = listed.get(mail.id) ?? 0, asked = query) => {
		const place = placeSince(mail.id, since);
		const stays = !place || samePlace(place, mail);
		return { place: stays ? null : place, shown: stays || covers(asked, place) };
	};

	/** The total of an answer to a request that left at `from`. */
	const count = (answer: number, from: number) => {
		total = answer;
		uncertain = moving.size > 0 || clock !== from;
		uncounted = new Set(
			base
				.filter((mail) => {
					const known = placed.get(mail.id);
					if (!known || known.at > from || known.at <= (listed.get(mail.id) ?? 0)) return false;
					return !samePlace(known.place, mail) && !covers(query, known.place);
				})
				.map((mail) => mail.id)
		);
	};

	/** The open mail, and its last version seen here: it stays while it is open. */
	let held: number | null = null;
	let kept: Mail | null = null;

	const render = () => {
		const chosen = (mail: Mail) => {
			const choice = sent.get(mail.id);
			const { place } = locate(mail);
			if (!choice && !place) return mail;
			return { ...mail, ...place, is_read: choice ? choice.read : mail.is_read };
		};
		const shown = base.filter((mail) => locate(mail).shown).map(chosen);
		hidden = 0;
		for (const mail of base) {
			hidden += Number(!locate(mail).shown) - Number(uncounted.has(mail.id));
		}
		const found = base.find((mail) => mail.id === held);
		if (found) kept = found;
		else if (kept && locate(kept).shown) {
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
		const from = clock;
		const page = await attempt(asked);
		if (id !== latest) return;
		loading = false;
		failed = page === null;
		if (page) {
			query = asked;
			pages = 1;
			listed.clear();
			base = page.items;
			for (const { id } of base) listed.set(id, from);
			count(page.total, from);
			render();
			next = page.next_before;
			loaded = true;
			moreFailed = false;
			outdated = false;
			fill();
		}
		if (missed) changed();
	}

	async function more(): Promise<void> {
		if (next === null || loadingMore || loading) return;
		const id = latest;
		const from = clock;
		loadingMore = true;
		const page = await attempt({ ...query, before: next });
		if (id !== latest) return;
		loadingMore = false;
		moreFailed = page === null;
		if (!page) return;
		const known = new Set(base.map((mail) => mail.id));
		const added = page.items.filter((mail) => !known.has(mail.id));
		for (const mail of added) listed.set(mail.id, from);
		base = [...base, ...added];
		count(page.total, from);
		render();
		next = page.next_before;
		pages++;
		fill();
	}

	/** Every mail loaded has left: those of the next page, if any, take their place. */
	function fill(): void {
		if (items.length === 0 && base.length > 0) void more();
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
		if (moving.size > 0) {
			// The server moves them one by one: it is compared once they have all moved.
			waiting = latest;
			return;
		}
		const id = latest;
		const mine = ++checks;
		const from = clock;
		const page = await attempt(query);
		if (id !== latest || mine !== checks || !page) return;
		// Something was chosen here meanwhile, that this answer may not know.
		if (clock !== from || moving.size > 0) return changed();
		const ours = base
			.filter((mail) => locate(mail).shown)
			.map((mail) => ({ ...mail, ...locate(mail).place }));
		const theirs = page.items;
		const shown = Math.min(ours.length, theirs.length);
		const start = (mails: Mail[]) => JSON.stringify(mails.slice(0, shown));
		if (start(theirs) !== start(ours)) outdated = true;
		else if (uncertain) {
			count(page.total, from);
			render();
		} else outdated = page.total !== total - hidden;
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
				const gone = base.filter((mail) => !left.includes(mail) && !uncounted.has(mail.id));
				total = Math.max(0, total - gone.length);
				base = left;
			}
		}
		render();
	}

	/** `true`: they are there, `null`: some may not be, and the list is to be read again. */
	function settleMove(
		mails: { id: number; place: Place }[],
		mine: number,
		outcome: boolean | null
	): void {
		if (outcome !== false) clock++;
		for (const { id, place } of mails) {
			if (moving.get(id)?.order === mine) moving.delete(id);
			if (outcome !== false && (placed.get(id)?.order ?? 0) < mine) {
				placed.set(id, { place, order: mine, at: clock });
			}
		}
		render();
		if (moving.size === 0 && waiting === latest) {
			waiting = -1;
			changed();
		}
	}

	/** Some mails are not where the screen says, and the server did not say which ones. */
	async function reread(): Promise<void> {
		if (pages === 1 && deps.mayRefresh()) await load();
		else outdated = true;
	}

	return {
		get items() {
			return items;
		},
		/** How many mails match, on every page. */
		get total() {
			return Math.max(0, total - hidden);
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
			labels.clear();
			uncounted.clear();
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
		more,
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
		/** The same for its place. */
		place: placeSince,
		/** Whether a move made here put it where it is. */
		movedHere: (mail: Mail): boolean => labels.get(mail.id) === mail.location,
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
			let again = false;
			for (let at = 0; at < ids.length; at += MARK_MAX) {
				// Undo came first: what was not sent yet has nothing left to say.
				const part = ids.slice(at, at + MARK_MAX).filter((id) => sent.get(id)?.order === mine);
				if (part.length === 0) continue;
				const lost = await deps.markMany(part, read).catch(() => null);
				if (lost === null) {
					result.failed += part.length;
					settle(part, read, mine, false);
				} else if (lost === 'unknown') {
					result.unsure = again = true;
					settle(part, read, mine, null);
				} else {
					result.failed += lost;
					const all = lost >= part.length;
					if (lost > 0 && !all) again = true;
					settle(part, read, mine, lost === 0 ? true : all ? false : null);
				}
			}
			if (again) await reread();
			return result;
		},
		/**
		 * Moves mails, at once on screen: those the filters no longer show leave the list, and
		 * come back when the mailbox did not take them.
		 */
		move(mails: Movable[], to: MoveTarget): Move {
			const mine = ++order;
			const there: Place = { location: to, folder_path: null };
			const jobs: { id: number; count: number }[] = [];
			let undone = false;
			let starting: Promise<unknown> = Promise.resolve();
			for (const { id } of mails) {
				moving.set(id, { place: there, order: mine });
				labels.set(id, to);
			}
			render();
			fill();

			const run = async (): Promise<Moved> => {
				const result: Moved = { failed: 0, unsure: false };
				let again = false;
				for (let at = 0; at < mails.length && !undone; at += MARK_MAX) {
					const part = mails.slice(at, at + MARK_MAX).map(({ id }) => ({ id, place: there }));
					const start = deps
						.startMove(
							part.map(({ id }) => id),
							to
						)
						.catch(() => null)
						.then((id) => {
							if (id !== null) jobs.push({ id, count: part.length });
							return id;
						});
					starting = start;
					const id = await start;
					const end = id === null ? null : await deps.moveEnd(id).catch(() => null);
					if (id === null) {
						result.failed += part.length;
						settleMove(part, mine, false);
					} else if (end === null) {
						result.unsure = again = true;
						settleMove(part, mine, null);
					} else {
						result.failed += end.failed;
						const all = end.failed >= part.length;
						if (!all && end.failed + end.skipped > 0) again = true;
						settleMove(part, mine, !all);
					}
				}
				// The undo speaks for both.
				if (undone) return { failed: 0, unsure: false };
				if (again) await reread();
				return result;
			};

			const undo = async (): Promise<Moved> => {
				undone = true;
				const back = ++order;
				const origins = mails.map(({ id, location, folder_path }) => ({
					id,
					place: { location, folder_path }
				}));
				for (const { id, place } of origins) {
					moving.set(id, { place, order: back });
					labels.delete(id);
				}
				render();
				// A job may be starting: it is to be undone too.
				await starting;
				const result: Moved = { failed: 0, unsure: false };
				await Promise.all(
					jobs.map(async ({ id, count }) => {
						const undo = await deps.startUndo(id).catch(() => null);
						const end = undo === null ? null : await deps.moveEnd(undo).catch(() => null);
						if (undo === null) result.failed += count;
						else if (end === null) result.unsure = true;
						// Moved again since, from here or elsewhere: it is left alone.
						else result.failed += end.failed + end.skipped;
					})
				);
				const none = !result.unsure && result.failed >= mails.length;
				const all = !result.unsure && result.failed === 0;
				settleMove(origins, back, all ? true : none ? false : null);
				if (!all && !none) await reread();
				else if (all && (loading || mails.some((mail) => !base.some(({ id }) => id === mail.id)))) {
					// The list was read in between, or is being: it cannot show them again by itself.
					if (pages === 1 && deps.mayRefresh()) await load();
					else changed();
				}
				return result;
			};
			return { ended: run(), undo };
		}
	};
}

export type MailList = ReturnType<typeof createMailList>;

/* eslint-disable svelte/prefer-svelte-reactivity -- the maps and sets here are never read by a template */
import type { components } from '../api/schema';
import { followUpOf, type FollowUp } from '../moves/follow-up';
import type { MoveEnd } from '../moves/jobs';
import type { Locked } from '../moves/locks';
import type { Muted } from '../moves/mutes';
import { samePlace, type Movable, type Moved, type MoveTarget, type Place } from '../moves/moves';
import type { MailQuery } from './filters';

export type Mail = components['schemas']['MailDto'];
type MailPage = components['schemas']['MailPageDto'];
type ConversationPage = components['schemas']['ConversationPageDto'];
/** What a row says of its whole conversation, the mails that the filters leave out included. */
export type Conversation = Omit<components['schemas']['ConversationItemDto'], 'mails'>;

/** The changes the server announces within this time make one refresh. */
export const CHANGES_MS = 800;
/** The most mails one request may mark, lock or move. */
export const MARK_MAX = 1000;

export interface MailListDeps {
	/**
	 * `null` (or a throw) means that it failed. Given conversations, the list still holds
	 * their mails, each with its own state, and makes one row of them.
	 */
	fetchPage(query: MailQuery): Promise<MailPage | ConversationPage | null>;
	/** `false` when the mailbox did not take it. */
	markOne(id: number, read: boolean): Promise<boolean>;
	/** How many mails failed once the job has ended; `null` when it never started. */
	markMany(ids: number[], read: boolean): Promise<number | 'unknown' | null>;
	/** `null` when the server refused: it holds the lock whatever the mailbox says. */
	lockOne(id: number, locked: boolean): Promise<Locked | null>;
	lockMany(ids: number[], locked: boolean): Promise<Locked | null>;
	/** The conversation of the mail; `null` when the server refused. */
	mute(id: number, muted: boolean): Promise<Muted | 'no_conversation' | null>;
	/** The mails that changed; `null` when the server refused. */
	confirmSpam(ids: number[], confirmed: boolean): Promise<number[] | null>;
	/** The same, for the statistics. */
	leaveOut(ids: number[], leftOut: boolean): Promise<number[] | null>;
	/** The same; settled, the earlier mails of their conversations change too. */
	settle(ids: number[], settled: boolean): Promise<number[] | null>;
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

/** What became of a choice that the server takes only for some of the mails. */
export interface Some {
	/** The mails that changed: the ones to undo. The others were left alone, or `failed`. */
	changed: number[];
	failed: number;
	/** Of the failed ones, those whose answer never came: they may have changed. */
	lost: number[];
	/** Mails that changed with them, not asked for: to undo too. */
	others?: number[];
}

/** What the user chooses for a mail, its place aside. */
const SWITCHES = [
	'is_read',
	'locked',
	'muted',
	'tag',
	'sorted',
	'is_phishing',
	'spam_confirmed',
	'left_out',
	'to_reply',
	'waiting'
] as const;
export type Switch = (typeof SWITCHES)[number];
export type Choice = Partial<Pick<Mail, Switch>>;
type Value = Mail[Switch];
/** The choices sent for many mails at once, one request after the other. */
type Shared = 'spam' | 'statistics' | 'follow_up';
interface Choices {
	/** The last choice for each mail that waits for its answer: shown over `base`. */
	sent: Map<number, { value: Value; order: number }>;
	/** The last choice the server took for each mail, and when. */
	taken: Map<number, { value: Value; order: number; at: number }>;
}
const namesOf = (choice: Choice) => SWITCHES.filter((name) => Object.hasOwn(choice, name));

/** Whether the filters show the mail, as far as its switches go: no stricter than the server. */
const passes = (query: MailQuery, mail: Mail): boolean =>
	(!query.unread || mail.is_read === false) &&
	(!query.to_reply || followUpOf(mail) === 'to_reply') &&
	(!query.waiting || followUpOf(mail) === 'waiting') &&
	(!query.locked || mail.locked) &&
	(!query.muted || mail.muted) &&
	(!(query.tag?.length || query.untagged) ||
		(mail.tag === null ? query.untagged === true : (query.tag ?? []).includes(mail.tag))) &&
	(!query.tagged || mail.tag !== null) &&
	(!query.sort_failed || mail.tag === null) &&
	(!query.phishing || mail.is_phishing) &&
	(query.left_out == null || mail.left_out === query.left_out) &&
	(!query.hide_spam || (mail.tag !== 'spam' && !mail.is_phishing));

/** What a move made here changes: sent to the junk by the user, a mail is confirmed spam. */
const at = (place: Place) => ({
	...place,
	spam_confirmed: place.location === 'junk' && (place.spam_confirmed ?? true)
});

/** A move on its way. */
export interface Move {
	/** Once every job has ended; nothing failed when it was undone meanwhile. */
	ended: Promise<Moved>;
	/** Once. The mails are back on screen at once; the server is asked once `after` has settled. */
	undo(after?: Promise<unknown>): Promise<Moved>;
}

/** Whether the filters show the mails of this place, one where a mail can be sent. */
const covers = (query: MailQuery, { location }: Place): boolean => {
	if (query.to_reply && location !== 'inbox') return false;
	return query.location?.length || query.folder?.length
		? (query.location ?? []).some((one) => one === location)
		: location !== 'junk' && location !== 'trash';
};

/** As the server would say it: what was chosen here may have ended the state of a mail. */
const upToDate = (mail: Mail): Mail => {
	const state = followUpOf(mail);
	return { ...mail, to_reply: state === 'to_reply', waiting: state === 'waiting' };
};

/** A page as the list holds it: `of` gives the conversation of its mails, when grouped. */
interface Page {
	items: Mail[];
	of: Map<number, Conversation>;
	total: number;
	next_before: string | null;
}
function pageOf({ items, total, next_before }: MailPage | ConversationPage): Page {
	const page: Page = { items: [], of: new Map(), total, next_before };
	for (const item of items) {
		if (!('mails' in item)) {
			page.items.push(item);
			continue;
		}
		const { mails, ...conversation } = item;
		page.items.push(...mails);
		for (const { id } of mails) page.of.set(id, conversation);
	}
	return page;
}
/** Newest first, as the server lists them. */
const newestFirst = (a: Mail, b: Mail) =>
	Date.parse(b.received_at) - Date.parse(a.received_at) || b.id - a.id;

/** A mail whose state the server does not know is shown as read. */
export const isUnread = (mail: Mail): boolean => mail.is_read === false;

/** The mails on screen, the pages loaded, and how the list follows the server. */
export function createMailList(deps: MailListDeps) {
	/** The mails of each row, the one that names it first: alone, unless grouped. */
	let rows = $state.raw<Mail[][]>([]);
	const items = $derived(rows.map(([first]) => first));
	/** What the server said, the rows hidden here included. */
	let total = $state(0);
	/** The rows that `total` counts and a move takes out, less those that an undo puts back. */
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
	/** The conversations of these mails and of the open one; empty when the list is not grouped. */
	let conversations = $state.raw(new Map<number, Conversation>());
	/** The mails by row: those of one conversation together, or each one alone. */
	const grouped = (mails: Mail[]): Mail[][] => {
		if (conversations.size === 0) return mails.map((mail) => [mail]);
		const groups = new Map<number, Mail[]>();
		for (const mail of mails) {
			const of = conversations.get(mail.id)?.id ?? mail.id;
			const group = groups.get(of);
			if (group) group.push(mail);
			else groups.set(of, [mail]);
		}
		// Without its newest mail, a conversation is as old as the next one.
		return [...groups.values()]
			.map((group) => group.sort(newestFirst))
			.sort(([a], [b]) => newestFirst(a, b));
	};
	/** The rows that `total` counts and that lose, with what is not in `left`, their last mail. */
	const rowsGone = (before: Mail[], left: Mail[]): number => {
		const stays = new Set(left.map((mail) => mail.id));
		const counts = ({ id }: Mail) => !uncounted.has(id);
		return grouped(before).filter(
			(row) => row.some(counts) && !row.some((mail) => stays.has(mail.id) && counts(mail))
		).length;
	};
	const choices = Object.fromEntries(
		SWITCHES.map((name): [Switch, Choices] => [name, { sent: new Map(), taken: new Map() }])
	) as Record<Switch, Choices>;
	/** What was chosen for a mail, by the switches `pick` finds a choice for. */
	const choose = (pick: (of: Choices) => { value: Value } | undefined): Choice => {
		const choice: Choice = {};
		for (const name of SWITCHES) {
			const found = pick(choices[name]);
			if (found) Object.assign(choice, { [name]: found.value });
		}
		return choice;
	};
	/** Those the server took after `since`. */
	const takenSince = (id: number, since: number) =>
		choose(({ taken }) => {
			const choice = taken.get(id);
			return choice && choice.at > since ? choice : undefined;
		});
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
	/** `total` came while something was pending: it may count some of those mails or not. */
	let uncertain = false;
	/** The list, by its request, that waits for the answers before it is compared. */
	let waiting = -1;

	/**
	 * Something chosen here waits for its answer: the server may already list it, or not. It
	 * holds a lock, and announces it, before the mailbox answers.
	 */
	const pending = () => moving.size > 0 || SWITCHES.some((name) => choices[name].sent.size > 0);
	/** Once nothing is pending, the list that waited for it is compared. */
	const compareLater = () => {
		if (pending() || waiting !== latest) return;
		waiting = -1;
		changed();
	};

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
		uncertain = pending() || clock !== from;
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
	/** What the open mail last said of itself: once out of the list, nothing else refreshes it. */
	let learned: Choice = {};

	const render = () => {
		const chosen = (mail: Mail) => {
			const choice = choose(({ sent }) => sent.get(mail.id));
			const { place } = locate(mail);
			if (!place && Object.keys(choice).length === 0) return mail;
			return { ...mail, ...(place && at(place)), ...choice };
		};
		const shown = base.filter((mail) => locate(mail).shown).map(chosen);
		hidden = 0;
		for (const row of grouped(base)) {
			hidden += Number(!row.some((mail) => locate(mail).shown));
			hidden -= Number(row.every(({ id }) => uncounted.has(id)));
		}
		const found = base.find((mail) => mail.id === held);
		if (found) kept = found;
		else if (kept && locate(kept).shown) {
			const { id, received_at: at } = kept;
			// Newest first, as the server lists them.
			const after = shown.findIndex(
				(mail) => mail.received_at < at || (mail.received_at === at && mail.id < id)
			);
			shown.splice(after < 0 ? shown.length : after, 0, chosen({ ...kept, ...learned }));
		}
		rows = grouped(shown);
	};

	/** A page, corrected by the choices the server took while it was on its way. */
	async function attempt(asked: MailQuery): Promise<Page | null> {
		const from = clock;
		const answer = await deps.fetchPage(asked).catch(() => null);
		if (!answer) return null;
		const page = pageOf(answer);
		const mails = page.items
			.map((mail) => ({ ...mail, ...takenSince(mail.id, from) }))
			.filter((mail) => passes(asked, mail));
		const rowsOf = (some: Mail[]) => new Set(some.map(({ id }) => page.of.get(id)?.id ?? id)).size;
		return { ...page, items: mails, total: page.total - (rowsOf(page.items) - rowsOf(mails)) };
	}

	/** Takes what a page says of its conversations; `all`: they are the only ones left. */
	function learnConversations(of: Map<number, Conversation>, all = false): void {
		const known = new Map(all ? [] : conversations);
		const open = kept && conversations.get(kept.id);
		if (kept && open) known.set(kept.id, open);
		const latest = new Map([...of.values()].map((one) => [one.id, one]));
		for (const [id, one] of known) known.set(id, latest.get(one.id) ?? one);
		for (const [id, one] of of) known.set(id, one);
		conversations = known;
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
			learnConversations(page.of, true);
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
		learnConversations(page.of);
		base = [...base, ...added];
		count(page.total, from);
		render();
		next = page.next_before;
		pages++;
		fill();
	}

	/** Every mail loaded has left: those of the next page, if any, take their place. */
	function fill(): void {
		if (rows.length === 0 && base.length > 0) void more();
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
		if (pending()) {
			// The server takes them one by one: it is compared once it has them all.
			waiting = latest;
			return;
		}
		const id = latest;
		const mine = ++checks;
		const from = clock;
		const page = await attempt(query);
		if (id !== latest || mine !== checks || !page) return;
		// Something was chosen here meanwhile, that this answer may not know.
		if (clock !== from || pending()) return changed();
		const here = base
			.filter((mail) => locate(mail).shown)
			.map((mail) => {
				const { place } = locate(mail);
				return place ? { ...mail, ...at(place) } : mail;
			});
		const theirs = page.items;
		let known = grouped(here);
		if (page.of.size > 0 && page.next_before !== null) {
			// A conversation whose newest mail has left may now be of a later page.
			const last = theirs.findLast(
				(mail, at) => at === 0 || page.of.get(mail.id)?.id !== page.of.get(theirs[at - 1].id)?.id
			)!;
			known = known.filter(([first]) => newestFirst(first, last) <= 0);
		}
		const ours = known.flat();
		const shown = Math.min(ours.length, theirs.length);
		const start = (mails: Mail[]) => JSON.stringify(mails.slice(0, shown).map(upToDate));
		if (start(theirs) !== start(ours)) {
			outdated = true;
			return;
		}
		// Who wrote, and how many mails there are elsewhere, move nothing on screen.
		if (page.of.size > 0) learnConversations(page.of);
		if (uncertain) {
			count(page.total, from);
			render();
		} else outdated = page.total !== total - hidden;
	}

	/** Settles a choice: `true` taken, `false` refused, `null` nobody can say. */
	function settle(ids: number[], choice: Choice, mine: number, outcome: boolean | null): void {
		if (outcome) clock++;
		/** An older choice may be answered after a newer one, which holds. */
		const won = new Map<number, Choice>();
		for (const name of namesOf(choice)) {
			const { sent, taken } = choices[name];
			const value = choice[name]!;
			for (const id of ids) {
				if (sent.get(id)?.order === mine) sent.delete(id);
				if (outcome === false || (taken.get(id)?.order ?? 0) >= mine) continue;
				won.set(id, { ...won.get(id), [name]: value });
				if (outcome) taken.set(id, { value, order: mine, at: clock });
			}
		}
		base = base.map((mail) => (won.has(mail.id) ? { ...mail, ...won.get(mail.id) } : mail));
		if (outcome) {
			if (kept) kept = { ...kept, ...won.get(kept.id) };
			if (held !== null) learned = { ...learned, ...won.get(held) };
		}
		if (outcome !== null) {
			// Refused, a choice may have been all that kept its mail after an earlier one.
			const about = new Set(ids);
			const waits = ({ id }: Mail) => namesOf(choice).some((name) => choices[name].sent.has(id));
			const left = base.filter((mail) => !about.has(mail.id) || waits(mail) || passes(query, mail));
			total = Math.max(0, total - rowsGone(base, left));
			base = left;
		}
		render();
		compareLater();
	}

	/**
	 * Switches mails, at once on screen. `ask` says how many of a part failed, as `markMany`;
	 * `nothing`: there was nothing to ask, and the mails are as the server has them.
	 * A mail refused is put back; when the server does not say which ones were, the list is
	 * read again, or offered to be.
	 */
	async function change(
		ids: number[],
		choice: Choice,
		ask: (part: number[]) => Promise<number | 'unknown' | 'nothing' | null>
	): Promise<Marked> {
		const names = namesOf(choice);
		const mine = ++order;
		for (const name of names) {
			for (const id of ids) choices[name].sent.set(id, { value: choice[name]!, order: mine });
		}
		const waits = (id: number) => names.some((name) => choices[name].sent.get(id)?.order === mine);
		render();
		const result: Marked = { failed: 0, unsure: false };
		let again = false;
		for (let at = 0; at < ids.length; at += MARK_MAX) {
			// Undo came first: what was not sent yet has nothing left to say.
			const part = ids.slice(at, at + MARK_MAX).filter(waits);
			if (part.length === 0) continue;
			const lost = await ask(part).catch(() => null);
			if (lost === 'nothing') {
				settle(part, choice, mine, false);
				continue;
			}
			if (lost === 'unknown') {
				result.unsure = again = true;
				settle(part, choice, mine, null);
				continue;
			}
			const failed = lost ?? part.length;
			result.failed += failed;
			const all = failed >= part.length;
			if (failed > 0 && !all) again = true;
			settle(part, choice, mine, failed === 0 ? true : all ? false : null);
		}
		if (again) await reread();
		return result;
	}

	/** The last request about each mail, or of each kind: an opposite one could overtake it. */
	const queue = new Map<number | Shared, Promise<unknown>>();
	function inTurn<T>(of: number | Shared, ask: () => Promise<T>): Promise<T> {
		const last = queue.get(of);
		const mine = last ? last.then(ask, ask) : ask();
		queue.set(of, mine);
		const leave = () => {
			if (queue.get(of) === mine) queue.delete(of);
		};
		mine.then(leave, leave);
		return mine;
	}

	/** A choice the server takes only for some of the mails, which it names. */
	async function changeSome(
		ids: number[],
		choice: Choice,
		of: Shared,
		among: Promise<number[]> | undefined,
		ask: (some: number[]) => Promise<number[] | null>
	): Promise<Some> {
		const changed: number[] = [];
		const lost: number[] = [];
		let asked = 0;
		// Of those asked for: the others of a part were not concerned.
		let failed = 0;
		await change(ids, choice, (part) =>
			inTurn(of, async () => {
				const only = among && (await among);
				const some = only ? part.filter((id) => only.includes(id)) : part;
				if (some.length === 0) return 'nothing';
				const answer = await ask(some).catch(() => {
					lost.push(...some);
					return null;
				});
				if (answer === null) {
					failed += some.length;
					return null;
				}
				asked += part.length;
				changed.push(...answer);
				return 0;
			})
		);
		// Those left alone are not what the screen says.
		if (changed.length < asked) await reread();
		return { changed, failed, lost };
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
		compareLater();
	}

	/** Some mails are not where the screen says, and the server did not say which ones. */
	async function reread(): Promise<void> {
		if (pages === 1 && deps.mayRefresh()) await load();
		else outdated = true;
	}

	return {
		/** The newest mail of each row. */
		get items() {
			return items;
		},
		/** The mails of the row that `id` names, newest first. */
		mailsOf: (id: number): Mail[] => rows.find(([first]) => first.id === id) ?? [],
		/** The row that holds the mail, by its place; -1 when none does. */
		rowOf: (id: number | null): number =>
			rows.findIndex((row) => row.some((mail) => mail.id === id)),
		/** What the list knows of the conversation of the mail, when it is grouped. */
		conversationOf: (id: number): Conversation | undefined => conversations.get(id),
		/** How many rows match, on every page. */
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
			conversations = new Map();
			labels.clear();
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
			learned = {};
			render();
		},
		/** What the server says of the open mail, asked for at `since`: for the row kept for it. */
		learn(mail: Pick<Mail, 'id' | Switch>, since: number): void {
			if (mail.id !== held) return;
			const read = Object.fromEntries(SWITCHES.map((name) => [name, mail[name]])) as Choice;
			learned = { ...read, ...takenSince(mail.id, since) };
			render();
		},
		more,
		changed,
		/** To give `choice` when a request leaves. */
		stamp: (): number => clock,
		/**
		 * What was chosen here for a mail, when a request that left at `since` cannot know it:
		 * the server has not answered yet, or took it since.
		 */
		choice: (id: number, since: number): Choice => ({
			...takenSince(id, since),
			...choose(({ sent }) => sent.get(id))
		}),
		/** The same for its place. */
		place: placeSince,
		/** Whether a move made here put it where it is. */
		movedHere: (mail: Mail): boolean => labels.get(mail.id) === mail.location,
		stop(): void {
			clearTimeout(timer);
			latest++;
		},
		mark: (ids: number[], read: boolean): Promise<Marked> =>
			change(ids, { is_read: read }, async (part) => {
				if (ids.length > 1) return deps.markMany(part, read);
				return (await deps.markOne(part[0], read)) ? 0 : 1;
			}),
		async lock(ids: number[], locked: boolean): Promise<Locked> {
			let [waiting, unsupported] = [0, 0];
			const { failed } = await change(ids, { locked }, async (part) => {
				const end = await (ids.length > 1
					? deps.lockMany(part, locked)
					: deps.lockOne(part[0], locked));
				waiting += end?.waiting ?? 0;
				unsupported += end?.unsupported ?? 0;
				return end && end.failed;
			});
			return { failed, waiting, unsupported };
		},
		/**
		 * Mutes or unmutes the conversation of a mail, which shows it at once. The mails the
		 * server archives, and the `others` known to be of the same conversation, follow once
		 * it has answered.
		 */
		async mute(
			id: number,
			muted: boolean,
			others: number[] = []
		): Promise<Muted | 'no_conversation' | null> {
			let answer: Muted | 'no_conversation' | null = null;
			const mine = order + 1;
			await change([id], { muted }, async () => {
				answer = await deps.mute(id, muted);
				if (answer === null || answer === 'no_conversation') return null;
				settle([...answer.archiving, ...others], { muted }, mine, true);
				return 0;
			});
			return answer;
		},
		/**
		 * Corrects a mail, at once on screen. Its corrections go one after the other: `ask`
		 * sends this one, and says where the server stored something else than `choice`. Gives
		 * what the server stored, `null` when it refused.
		 */
		async correct(
			id: number,
			choice: Choice,
			ask: () => Promise<Choice | 'nothing' | null>
		): Promise<Choice | 'nothing' | null> {
			const stored = { ...choice };
			let nothing = false;
			const { failed } = await change([id], stored, async () => {
				const answer = await inTurn(id, ask);
				nothing = answer === 'nothing';
				if (answer === 'nothing' || answer === null) return answer;
				Object.assign(stored, answer);
				return 0;
			});
			if (nothing) return 'nothing';
			return failed === 0 ? stored : null;
		},
		/**
		 * Confirms that mails are spam, or takes it back, at once on screen; `among`: only
		 * for those, known once an earlier request is answered.
		 */
		confirm: (ids: number[], confirmed: boolean, among?: Promise<number[]>): Promise<Some> =>
			changeSome(ids, { spam_confirmed: confirmed }, 'spam', among, (some) =>
				deps.confirmSpam(some, confirmed)
			),
		/** Leaves mails out of the statistics, or counts them again, in the same way. */
		leaveOut: (ids: number[], leftOut: boolean, among?: Promise<number[]>): Promise<Some> =>
			changeSome(ids, { left_out: leftOut }, 'statistics', among, (some) =>
				deps.leaveOut(some, leftOut)
			),
		/**
		 * Says that nothing more is expected of mails in a state, or takes it back: then
		 * `among` also names the earlier mails that were settled with them.
		 */
		async settle(
			mails: { id: number; state: FollowUp }[],
			settled: boolean,
			among?: Promise<number[]>
		): Promise<Some> {
			const asked = new Set(mails.map(({ id }) => id));
			const others: number[] = [];
			const parts = (['to_reply', 'waiting'] as const).map((state) => {
				const ids = mails.filter((mail) => mail.state === state).map(({ id }) => id);
				return changeSome(ids, { [state]: !settled }, 'follow_up', among, async (some) => {
					const answer = await deps.settle(some, settled);
					others.push(...(answer ?? []).filter((id) => !asked.has(id)));
					return answer && answer.filter((id) => some.includes(id));
				});
			});
			const rest = inTurn('follow_up', async () => {
				const earlier = [...new Set(await among)].filter((id) => !asked.has(id));
				if (earlier.length === 0) return 0;
				const answer = await deps.settle(earlier, settled).catch(() => null);
				return answer ? 0 : earlier.length;
			});
			const ends = await Promise.all(parts);
			return {
				changed: ends.flatMap((end) => end.changed),
				failed: ends.reduce((sum, end) => sum + end.failed, await rest),
				lost: ends.flatMap((end) => end.lost),
				others
			};
		},
		/**
		 * Moves mails, at once on screen: those the filters no longer show leave the list, and
		 * come back when the mailbox did not take them. `started` is the job of a move the
		 * server began by itself, and how many mails it moves: some may not be known here.
		 */
		move(mails: Movable[], to: MoveTarget, started?: { job: number; count: number }): Move {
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
				const size = started === undefined ? MARK_MAX : Math.max(mails.length, 1);
				// A job of the server is followed even when no mail of it is known here.
				for (let at = 0; (at === 0 || at < mails.length) && !undone; at += size) {
					const part = mails.slice(at, at + size).map(({ id }) => ({ id, place: there }));
					const ids = part.map(({ id }) => id);
					const count = started?.count ?? part.length;
					const start = (
						started === undefined ? deps.startMove(ids, to) : Promise.resolve(started.job)
					)
						.catch(() => null)
						.then((id) => {
							if (id !== null) jobs.push({ id, count });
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
						const all = count > 0 && end.failed >= count;
						if (!all && end.failed + end.skipped > 0) again = true;
						settleMove(part, mine, !all);
					}
				}
				// The undo speaks for both.
				if (undone) return { failed: 0, unsure: false };
				if (again) await reread();
				return result;
			};

			const undo = async (after?: Promise<unknown>): Promise<Moved> => {
				undone = true;
				const back = ++order;
				const origins = mails.map(({ id, location, folder_path, spam_confirmed }) => ({
					id,
					place: { location, folder_path, spam_confirmed }
				}));
				for (const { id, place } of origins) {
					moving.set(id, { place, order: back });
					labels.delete(id);
				}
				render();
				// A job may be starting: it is to be undone too.
				await Promise.allSettled([starting, after]);
				const result: Moved = { failed: 0, unsure: false };
				await Promise.all(
					jobs.map(async ({ id, count }) => {
						const undo = await deps.startUndo(id).catch(() => null);
						const end = undo === null ? null : await deps.moveEnd(undo).catch(() => null);
						if (undo === null) {
							result.failed += count;
							result.refused = true;
						} else if (end === null) result.unsure = true;
						// Moved again since, from here or elsewhere: it is left alone.
						else result.failed += end.failed + end.skipped;
					})
				);
				const total = started?.count ?? mails.length;
				const none = !result.unsure && total > 0 && result.failed >= total;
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

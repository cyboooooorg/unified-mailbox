<!-- The list of mails: its bar, its chips, and how it follows the server. -->
<script lang="ts">
	import { onMount, tick, untrack } from 'svelte';
	import { SvelteSet } from 'svelte/reactivity';
	import ListChecks from '@lucide/svelte/icons/list-checks';
	import Lock from '@lucide/svelte/icons/lock';
	import LockOpen from '@lucide/svelte/icons/lock-open';
	import MailIcon from '@lucide/svelte/icons/mail';
	import MailOpen from '@lucide/svelte/icons/mail-open';
	import MessageSquare from '@lucide/svelte/icons/message-square';
	import MessagesSquare from '@lucide/svelte/icons/messages-square';
	import X from '@lucide/svelte/icons/x';
	import { goto } from '$app/navigation';
	import { page } from '$app/state';
	import { m } from '#lib/paraglide/messages.js';
	import { api } from '../api/app';
	import type { components } from '../api/schema';
	import { events } from '../events/hub.svelte';
	import { formatNumber } from '../i18n/format';
	import { locale } from '../i18n/locale.svelte';
	import FiltersPanel from './FiltersPanel.svelte';
	import { loadGrouped, saveGrouped } from './grouping';
	import {
		chipsOf,
		isStart,
		isStarting,
		parseFilters,
		START,
		toQuery,
		toSearch,
		type Filters
	} from './filters';
	import {
		createMailList,
		isUnread,
		type Choice,
		type Mail,
		type Move,
		type Some,
		type Switch
	} from './list.svelte';
	import MailRow from './MailRow.svelte';
	import { chipName, tagName } from './names';
	import { applySearch, searchErrorText, type SearchError } from './search';
	import SearchHelp from './SearchHelp.svelte';
	import Shortcuts from './Shortcuts.svelte';
	import {
		confirmedText,
		confirmEndText,
		confirmUndoText,
		mayConfirm,
		mayCorrect,
		phishingText,
		TAG_KEY,
		taggedText,
		type Correctable
	} from '../moves/corrections';
	import {
		leftOutChanges,
		leftOutEndText,
		leftOutText,
		leftOutUndoText,
		type Countable
	} from '../moves/left-out';
	import {
		followUpOf,
		SETTLE_KEY,
		settleable,
		settledText,
		settleEndText,
		settleUndoText,
		type Followed
	} from '../moves/follow-up';
	import {
		confirmSpam,
		correctTag,
		flagPhishing,
		jobEnd,
		leaveOut,
		lockMany,
		lockOne,
		moveEnd,
		muteOne,
		settle as sendSettle,
		startMove,
		startUndo
	} from '../moves/jobs';
	import {
		LOCK_KEY,
		lockChanges,
		lockedText,
		lockEndText,
		makesLocked,
		type Lockable
	} from '../moves/locks';
	import { MUTE_KEY, mutedText, muteEndText, muteUndoText } from '../moves/mutes';
	import MoveButton from '../moves/MoveButton.svelte';
	import MoveMenu from '../moves/MoveMenu.svelte';
	import {
		applies,
		endText,
		MOVE_KEYS,
		movedText,
		undoText,
		type Movable,
		type MoveTarget,
		type Place
	} from '../moves/moves';
	import {
		comingBack,
		startTrust,
		trustedText,
		trustEndText,
		type TrustPreview
	} from '../moves/trust';
	import { createReloadSync, type Loaded } from '../status/sync';
	import { Button, Checkbox, Chip, ErrorMessage, IconButton, messages, SearchField } from '../ui';
	import { hovers, narrow, twoPanes } from '../ui/width.svelte';
	import { withMail } from '../reader/address';

	interface Props {
		/** The mail open beside the list, or in its place. */
		openId: number | null;
		/** The mail on its way to be the open one, otherwise the open one. */
		askedId: number | null;
		/** Out of sight, while a mail takes its place. */
		hidden: boolean;
		/** `move`: from the open mail to the next one; `next`: in place of one that left. */
		onopen: (mail: Mail, how: 'click' | 'key' | 'move' | 'next') => void;
		onclose: () => void;
		/** A choice of read or unread, and that the mailbox did not take all of it. */
		onmarked: (ids: number[], read: boolean) => void;
		onlocked: (ids: number[], locked: boolean) => void;
		onmuted: (ids: number[], muted: boolean) => void;
		oncorrected: (ids: number[], choice: Choice) => void;
		/** The key that opens the tags of the open mail. */
		ontagkey: () => void;
		/** The screen may no longer be what the server says: the open mail is to be read again. */
		onstale: () => void;
		/** Where a mail was sent, or put back. */
		onplaced: (id: number, place: Place) => void;
	}

	let {
		openId,
		askedId,
		hidden,
		onopen,
		onclose,
		onmarked,
		onlocked,
		onmuted,
		oncorrected,
		ontagkey,
		onstale,
		onplaced
	}: Props = $props();

	type Schemas = components['schemas'];

	let accounts = $state<Loaded<Schemas['AccountsDto']>>({ data: null, failed: false });
	let tags = $state<Loaded<Schemas['TagDto'][]>>({ data: null, failed: false });
	let folders = $state<Loaded<Schemas['MailFoldersDto']>>({ data: null, failed: false });
	const accountSync = createReloadSync(
		async () => (await api.GET('/api/v1/accounts')).data ?? null,
		(state) => (accounts = state)
	);
	const tagSync = createReloadSync(
		async () => (await api.GET('/api/v1/tags')).data ?? null,
		(state) => (tags = state)
	);
	const folderSync = createReloadSync(
		async () => (await api.GET('/api/v1/folders')).data ?? null,
		(state) => (folders = state)
	);

	/** What scrolls the list from 900 px; below, the window does. */
	let pane = $state<HTMLElement>();
	/** Where the window was when a mail took the place of the list. */
	let left = 0;
	/** Whichever of the two does not scroll stays at 0. */
	const atTop = () => (pane?.scrollTop ?? 0) < 8 && (hidden ? left : window.scrollY) < 8;

	let selecting = $state(false);
	/** The mails of the rows chosen: a row stays so when its newest mail leaves. */
	const selected = new SvelteSet<number>();
	/** One row for each conversation. */
	let grouped = $state(loadGrouped());
	function group(on: boolean) {
		grouped = on;
		saveGrouped(on);
	}

	const list = createMailList({
		fetchPage: async (query) => {
			const asked = { params: { query } };
			const { data } = grouped
				? await api.GET('/api/v1/conversations', asked)
				: await api.GET('/api/v1/mails', asked);
			return data ?? null;
		},
		markOne: async (id, read) =>
			(await api.PUT('/api/v1/mails/{id}/read', { params: { path: { id } }, body: { read } }))
				.response.ok,
		markMany: async (ids, read) => {
			const { data } = await api.POST('/api/v1/mails/read', { body: { ids, read } });
			if (!data) return null;
			const job = await jobEnd(data.job_id);
			return job?.status === 'succeeded' ? job.failed : 'unknown';
		},
		lockOne,
		lockMany,
		mute: muteOne,
		confirmSpam,
		leaveOut,
		settle: sendSettle,
		startMove,
		startUndo,
		moveEnd,
		mayRefresh: () => !selecting && atTop()
	});

	/** The minutes pass: "today" becomes yesterday while the app stays open. */
	let now = $state(new Date());

	const filters = $derived(parseFilters(new URLSearchParams(page.url.search)));
	const search = $derived(toSearch(filters));
	const known = $derived({
		tags: tags.data ?? [],
		accounts: accounts.data?.accounts ?? [],
		language: locale.current
	});
	const chips = $derived(
		chipsOf(filters).map((chip) => ({
			...chip,
			name: chipName(chip, known),
			quiet: isStarting(chip)
		}))
	);

	// By the text of the filters: a link that changes nothing reloads nothing.
	$effect(() => {
		const from = parseFilters(new URLSearchParams(search));
		void grouped;
		untrack(() => {
			leaveSelection();
			current = null;
			place = 0;
			now = new Date();
			void list.open(() => toQuery(from, new Date())).then(focusOnArrival);
		});
	});

	onMount(() => {
		void accountSync.load();
		void tagSync.load();
		void folderSync.load();
		const clock = setInterval(() => (now = new Date()), 60_000);
		// The first connection may come after the first load, and miss a change in between.
		const leave = events.subscribe({
			onConnect: () => {
				void accountSync.load();
				void tagSync.load();
				void folderSync.load();
				list.changed();
			},
			onEvent: (event) => {
				if (event.type === 'mails_changed') {
					list.changed();
					folderSync.changed();
				} else if (event.type === 'tags_changed') {
					tagSync.changed();
					list.changed();
				} else if (event.type === 'accounts_changed') {
					accountSync.changed();
					folderSync.changed();
					list.changed();
				}
			}
		});
		return () => {
			destroyed = true;
			clearInterval(clock);
			leave();
			list.stop();
		};
	});

	function show(next: Filters) {
		// A fixed app path: there is nothing to resolve against a base.
		// eslint-disable-next-line svelte/no-navigation-without-resolve
		void goto(`/inbox${withMail(toSearch(next), twoPanes.current ? openId : null)}`, {
			reset: false
		});
	}

	/** What stays in sight at the top: its chips and its error take more or fewer lines. */
	let barHeight = $state(0);
	let field = $state<{ focus(): void; blur(): void }>();
	let line = $state('');
	let searchError = $state<SearchError | null>(null);
	function submitSearch() {
		const next = applySearch(
			line,
			filters,
			{
				tags: tags.data,
				accounts: accounts.data?.accounts ?? null,
				folders: folders.data?.folders ?? null
			},
			new Date()
		);
		if ('error' in next) {
			searchError = next.error;
			// Nothing else loads again what failed: the next try may find it.
			if (next.error.code === 'not_loaded') {
				void { tags: tagSync, accounts: accountSync, folders: folderSync }[next.error.what].load();
			}
			return;
		}
		line = '';
		searchError = null;
		// What is there already is not one more step for Back.
		if (toSearch(next) !== search) show(next);
		// The keyboard of a phone hides the results.
		if (!hovers.current) field?.blur();
	}

	function leaveSearch() {
		const row = rowOf(active);
		// Nothing found: the shortcuts still work from nowhere.
		if (row) row.focus();
		else field?.blur();
	}

	/** `/`, from wherever nothing is typed nor chosen. */
	function searchKey(event: KeyboardEvent) {
		if (hidden || selecting) return;
		event.preventDefault();
		field?.focus();
	}
	const BUSY = 'input, textarea, select, [contenteditable], [role="dialog"], [role="menu"]';
	function windowKey(event: KeyboardEvent) {
		if (event.key !== '/' || event.defaultPrevented) return;
		if (event.ctrlKey || event.metaKey || event.altKey) return;
		if (event.target instanceof Element && event.target.closest(BUSY)) return;
		searchKey(event);
	}

	// The list: one stop for Tab, then the arrows go from mail to mail.
	let feed = $state<HTMLElement>();
	/** By its id: mails come and go above it. */
	let current = $state<number | null>(null);
	/** Where it was last, for the one that takes over when it leaves. */
	let place = $state(0);
	let shortcuts = $state(false);
	let arrived = false;
	const rowOf = (index: number) => feed?.children[index] as HTMLElement | undefined;
	const found = $derived(list.rowOf(current));
	const active = $derived(found >= 0 ? found : Math.min(place, Math.max(0, list.items.length - 1)));
	$effect(() => {
		if (found >= 0) place = found;
	});

	// Before the list leaves the screen, and once it is back.
	let was: number | null = null;
	let out = false;
	$effect.pre(() => {
		if (hidden && !out) left = window.scrollY;
	});
	// From the moment it is asked for: a key may take it out of the filters before it is there.
	$effect(() => {
		const id = askedId;
		untrack(() => list.hold(id));
	});
	$effect(() => {
		const id = openId;
		const gone = hidden;
		untrack(() => {
			if (gone) window.scrollTo(0, 0);
			else if (out) window.scrollTo(0, left);
			// Closed: the row has the focus again.
			if (id === null && was !== null) returnTo = was;
			// A key may have asked for another one since.
			else if (id !== null) current = askedId;
			was = id;
			out = gone;
		});
	});

	/** The mail just closed, whose row takes the focus once the list shows it. */
	let returnTo = $state<number | null>(null);
	$effect(() => {
		const closed = returnTo;
		// After a reload, the list may still be on its way.
		if (closed === null || hidden || !list.loaded) return;
		untrack(() => {
			returnTo = null;
			// Once the rows are those the list now holds.
			void tick().then(() => showRow(closed));
		});
	});

	/** The height of the navigation at the bottom of a phone. */
	const BOTTOM_BAR = 57;
	function showRow(id: number) {
		// The user went on to type: the next letters would be taken for shortcuts.
		if (document.activeElement?.matches('input, textarea')) return;
		const at = list.rowOf(id);
		const row = rowOf(at >= 0 ? at : active);
		if (!row) return;
		row.focus({ preventScroll: true });
		const { top, bottom } = row.getBoundingClientRect();
		// Where the list was is the rule; after a reload, it was never there.
		if (top < 0 || bottom > window.innerHeight - (narrow.current ? BOTTOM_BAR : 0)) {
			row.scrollIntoView({ block: 'center' });
		}
	}

	/** On a computer the shortcuts work at once; a phone has none. */
	function focusOnArrival() {
		if (arrived || !list.loaded) return;
		arrived = true;
		if (!narrow.current && document.activeElement === document.body) {
			// An open mail has its row, or the focus stays where it is.
			const at = openId === null ? 0 : list.rowOf(openId);
			void tick().then(() => rowOf(at)?.focus({ preventScroll: true }));
		}
	}

	function move(index: number) {
		if (index < 0 || index >= list.items.length) return;
		const mail = list.items[index];
		current = mail.id;
		const row = rowOf(index);
		// The scroll of the focus alone leaves, in Firefox, a row half under the bar.
		row?.focus({ preventScroll: true });
		row?.scrollIntoView({ block: 'nearest' });
		if (askedId !== null && twoPanes.current) onopen(mail, 'move');
	}

	function openRow(index: number, how: 'click' | 'key') {
		current = list.items[index].id;
		// A click leaves the focus in the list, in every browser.
		if (how === 'click' && twoPanes.current) rowOf(index)?.focus({ preventScroll: true });
		onopen(list.items[index], how);
	}

	// The focus never falls out of the screen with the mail or the button that had it.
	let inside = false;
	$effect(() => {
		void [list.items, list.outdated, selecting];
		if (inside && document.activeElement === document.body) {
			rowOf(untrack(() => active))?.focus({ preventScroll: true });
		}
	});
	function onfocusin(event: FocusEvent) {
		inside = true;
		const row = (event.target as HTMLElement).closest('article');
		if (row) current = Number(row.dataset.id);
	}
	function onfocusout(event: FocusEvent & { currentTarget: HTMLElement }) {
		const from = event.target as HTMLElement;
		const screen = event.currentTarget;
		// What is removed loses the focus too, and that is not leaving.
		setTimeout(() => {
			if (from.isConnected && !screen.contains(document.activeElement)) inside = false;
		});
	}

	/** The action of a key, from the list or, without its arrows, from the open mail. */
	function press(event: KeyboardEvent, from: number, arrows: boolean) {
		if (event.ctrlKey || event.metaKey || event.altKey) return;
		if (event.key === '/') return searchKey(event);
		const mail = list.items[from];
		/** From the list, the whole row; from the open mail, that mail alone, or the one on its way. */
		const row = mail ? list.mailsOf(mail.id) : [];
		const mails = arrows ? row : row.filter((one) => one.id === askedId);
		const openKey = () => openRow(from, 'key');
		/** Enter on a button of the row is for the button. */
		const onRow = (event.target as HTMLElement).localName === 'article';
		const moves = arrows || twoPanes.current;
		const next = moves && list.items.length > 0 ? () => move(from + 1) : undefined;
		const previous = moves && mail ? () => move(from - 1) : undefined;
		const keys: Record<string, (() => void) | undefined> = {
			j: next,
			k: previous,
			ArrowDown: arrows ? next : undefined,
			ArrowUp: arrows ? previous : undefined,
			Enter: arrows && onRow && !selecting && mail ? openKey : undefined,
			o: arrows && !selecting && mail ? openKey : undefined,
			x:
				arrows && mail
					? () => {
							selecting = true;
							toggle(mail.id);
						}
					: undefined,
			u: mail ? () => void (selected.size > 0 ? markSelection() : markRow(mails)) : undefined,
			z: messages.current?.undo ? () => messages.undo() : undefined,
			Escape: selecting ? leaveSelection : askedId !== null ? onclose : undefined,
			'?': () => (shortcuts = true)
		};
		const to = Object.hasOwn(MOVE_KEYS, event.key) ? MOVE_KEYS[event.key] : undefined;
		if (to) {
			// Held down, a key would send one mail after another.
			if (!event.repeat) actKey(to, mails);
			event.preventDefault();
			return;
		}
		if (event.key === LOCK_KEY) {
			if (!event.repeat) lockKey(mails);
			event.preventDefault();
			return;
		}
		if (event.key === MUTE_KEY) {
			if (!event.repeat) muteKey(mails);
			event.preventDefault();
			return;
		}
		if (event.key === SETTLE_KEY) {
			if (!event.repeat) settleKey(mails);
			event.preventDefault();
			return;
		}
		if (event.key === TAG_KEY) {
			// A selection has no single tag to change.
			if (!event.repeat && openId !== null && selection.length === 0) ontagkey();
			event.preventDefault();
			return;
		}
		const action = Object.hasOwn(keys, event.key) ? keys[event.key] : undefined;
		if (!action) return;
		event.preventDefault();
		action();
	}

	const onkeydown = (event: KeyboardEvent) => press(event, active, true);

	/** The accounts and tags the list loaded, which the open mail names too. */
	export function names() {
		return { accounts: accounts.data?.accounts ?? [], tags: tags.data ?? [] };
	}

	export const learn = (mail: Pick<Mail, 'id' | Switch>, since: number) => list.learn(mail, since);
	export const stamp = () => list.stamp();
	export const choice = (id: number, since: number) => list.choice(id, since);
	export const placeOf = (id: number, since: number) => list.place(id, since);

	/** A key pressed in the open mail, or while one is on its way: it is for the one asked for last. */
	export function readerKey(event: KeyboardEvent): void {
		const at = list.rowOf(askedId);
		// From a mail the list does not show, the next one is the first.
		press(event, at >= 0 || askedId !== null ? at : active, false);
	}

	function toggle(id: number) {
		const mails = list.mailsOf(id);
		const on = !isPicked(id);
		for (const mail of mails) {
			if (on) selected.add(mail.id);
			else selected.delete(mail.id);
		}
	}
	/** Whether the row that this mail names is chosen. */
	const isPicked = (id: number) => list.mailsOf(id).some((mail) => selected.has(mail.id));
	function leaveSelection() {
		selecting = false;
		selected.clear();
	}
	/** Of the rows still on screen: a refresh may have taken some away. */
	const picks = $derived(list.items.filter((mail) => isPicked(mail.id)));
	const allSelected = $derived(picks.length > 0 && picks.length === list.items.length);
	/** The mails of these rows. */
	const selection = $derived(picks.flatMap((mail) => list.mailsOf(mail.id)));
	const makesRead = $derived(selection.length === 0 || selection.some(isUnread));

	/** Marks the mails of a row read, or unread when they all are. */
	function markRow(mails: Mail[]): void {
		if (mails.length === 1) void setRead(mails[0].id, isUnread(mails[0]));
		else void markAll(mails);
	}

	/** Marks one mail, listed or not. */
	export async function setRead(id: number, read: boolean): Promise<void> {
		onmarked([id], read);
		const { failed } = await list.mark([id], read);
		if (failed > 0) {
			messages.follow(m.inbox_mark_failed());
			onstale();
		}
	}

	async function markSelection() {
		const asked = selection;
		leaveSelection();
		await markAll(asked);
	}
	async function markAll(mails: Mail[]) {
		const read = mails.some(isUnread);
		const ids = mails.filter((mail) => isUnread(mail) === read).map((mail) => mail.id);
		if (ids.length === 0) return;
		const count = formatNumber(ids.length, locale.current);
		const of = messages.show(
			read ? m.inbox_marked_read({ count }) : m.inbox_marked_unread({ count }),
			{
				undo: () => void mark(ids, !read)
			}
		);
		await mark(ids, read, of);
	}
	async function mark(ids: number[], read: boolean, of?: number) {
		onmarked(ids, read);
		const { failed, unsure } = await list.mark(ids, read);
		if (unsure || failed > 0) onstale();
		if (unsure) messages.follow(m.inbox_mark_unsure(), { of });
		else if (failed === 1) messages.follow(m.inbox_mark_failed(), { of });
		else if (failed > 1) {
			messages.follow(m.inbox_mark_failed_many({ count: formatNumber(failed, locale.current) }), {
				of
			});
		}
	}

	/** What a key moves: the selected mails, otherwise these ones. */
	export function actKey(to: MoveTarget, mails: Movable[]): void {
		if (selection.length > 0) actSelection(to);
		else act(to, mails);
	}
	function actSelection(to: MoveTarget) {
		if (!selection.some((one) => applies(to, one))) return;
		const asked = selection;
		leaveSelection();
		act(to, asked);
	}

	/** What the key locks or unlocks: the selected mails, otherwise these ones. */
	export function lockKey(mails: Lockable[]): void {
		if (selection.length > 0) lockSelection(makesLocked(selection));
		else lock(makesLocked(mails), mails);
	}
	function lockSelection(locked: boolean) {
		const asked = lockChanges(selection, locked);
		if (asked.length === 0) return;
		leaveSelection();
		lock(locked, asked);
	}

	/** Locks or unlocks these mails, listed or not. */
	export function lock(locked: boolean, asked: Lockable[]): void {
		const ids = lockChanges(asked, locked).map((mail) => mail.id);
		if (ids.length === 0) return;
		let undone = false;
		const undo = () => {
			undone = true;
			void sendLock(ids, !locked).then((end) => {
				messages.follow(lockEndText(!locked, end) ?? m.move_undone(), { minor: end.failed === 0 });
			});
		};
		const of = messages.show(lockedText(locked, ids.length), { undo });
		void sendLock(ids, locked).then((end) => {
			const text = lockEndText(locked, end);
			// The undo speaks for both.
			if (undone || text === null) return;
			messages.follow(text, { of, undo: end.failed < ids.length ? undo : undefined });
		});
	}
	async function sendLock(ids: number[], locked: boolean) {
		onlocked(ids, locked);
		const end = await list.lock(ids, locked);
		if (end.failed > 0) onstale();
		return end;
	}

	/** What the key mutes: the conversation of these mails, never those of a selection. */
	export function muteKey(mails: Pick<Mail, 'id' | 'muted'>[]): void {
		if (selection.length > 0 || mails.length === 0) return;
		void mute(mails[0].id, !mails.some((mail) => mail.muted));
	}

	/** The mails whose request waits or is on its way: an opposite one could overtake it. */
	const muting = new SvelteSet<number>();
	/** Ends with the last request. */
	let turn: Promise<unknown> = Promise.resolve();
	/** The screen was left: an answer that comes late opens and closes no mail. */
	let destroyed = false;

	/**
	 * Mutes or unmutes the conversation of a mail, listed or not. One at a time: the answer
	 * tells which mails are of the same conversation, and have nothing left to ask.
	 */
	export async function mute(id: number, muted: boolean): Promise<void> {
		if (muting.has(id)) return;
		muting.add(id);
		const asked = messages.stamp();
		const since = list.stamp();
		// Grouped, the list knows the other mails of the conversation.
		const row = list.items[list.rowOf(id)];
		const mates = row ? list.mailsOf(row.id).flatMap((one) => (one.id === id ? [] : one.id)) : [];
		const sent = turn.then(async () =>
			list.choice(id, since).muted === muted ? ('done' as const) : await sendMute(id, muted, mates)
		);
		turn = sent;
		const answer = await sent;
		muting.delete(id);
		if (answer === 'done') return;
		if (answer === null || answer === 'no_conversation') {
			const refused = muted ? m.mute_refused() : m.mute_undo_refused();
			messages.follow(answer === null ? refused : m.error_no_conversation());
			return;
		}
		if (!muted) {
			// No Undo: muting again would archive the mails put back in the inbox.
			messages.show(m.mute_unmuted(), { asked });
			return;
		}
		// The server archives those of the inbox only.
		const mails = answer.archiving.map((one) => ({
			id: one,
			location: 'inbox' as const,
			folder_path: null,
			sent: false,
			gone: false
		}));
		const move =
			answer.job === null
				? null
				: showMove(mails, 'archive', { job: answer.job, count: mails.length });
		const undo = () => void unmute(id, move, mails, mates);
		const of = messages.show(mutedText(mails.length), { undo, asked });
		if (!move) return;
		const text = muteEndText(await move.ended);
		if (text === null) return;
		messages.follow(text, { of, undo });
		onstale();
	}
	async function sendMute(id: number, muted: boolean, others: number[] = []) {
		onmuted([id], muted);
		const answer = await list.mute(id, muted, others);
		if (answer === null || answer === 'no_conversation') onstale();
		else onmuted([...answer.archiving, ...others], muted);
		return answer;
	}
	/** Unmutes first: a mail put back in a muted conversation is one the user wants there. */
	async function unmute(id: number, move: Move | null, mails: Movable[], mates: number[]) {
		const others = [...mails.map((mail) => mail.id), ...mates];
		muting.add(id);
		const unmuted = sendMute(id, false, others).finally(() => muting.delete(id));
		const back = move ? await takeBack(move, mails, unmuted) : { failed: 0, unsure: false };
		const answer = await unmuted;
		const done = answer !== null && answer !== 'no_conversation';
		const minor = done && !back.unsure && back.failed === 0;
		messages.follow(muteUndoText(done, back), { minor });
	}

	/** Gives a mail, listed or not, another tag. It stays where it is. */
	export function setTag(mail: Correctable, tag: string): void {
		if (!mayCorrect(mail) || mail.tag === tag) return;
		// As the server does: only spam is phishing.
		const choice = { tag, sorted: true, ...(tag === 'spam' ? {} : { is_phishing: false }) };
		const { is_phishing } = mail;
		correct(mail.id, choice, {
			before: { tag: mail.tag, sorted: mail.sorted, is_phishing },
			text: taggedText(mail, tag, tagName(tag, known.tags)),
			refused: m.correct_tag_failed,
			send: () => correctTag(mail.id, { tag }),
			lost: { tag: mail.tag, is_phishing },
			takeBack: async (was) =>
				(await correctTag(mail.id, was)) && {
					...was,
					...(was.tag === null ? {} : { sorted: true })
				}
		});
	}

	/** Flags a mail, listed or not, as phishing, or clears the flag. */
	export function setPhishing(mail: Correctable, phishing: boolean): void {
		if (!mayCorrect(mail) || mail.is_phishing === phishing) return;
		const flag = async (on: boolean) => ((await flagPhishing(mail.id, on)) ? {} : null);
		correct(
			mail.id,
			{ is_phishing: phishing },
			{
				before: { is_phishing: !phishing },
				text: phishingText(mail, phishing),
				refused: m.correct_phishing_failed,
				send: () => flag(phishing),
				lost: {},
				takeBack: () => flag(!phishing)
			}
		);
	}

	interface Correction<T> {
		/** What the screen showed, for what the correction changes. */
		before: Choice;
		text: string;
		refused: () => string;
		send: () => Promise<T | null>;
		/** Given what `send` answered, or `lost` when no answer came: it may have applied. */
		takeBack: (was: T) => Promise<Choice | null>;
		lost: T;
	}
	/** Shows a correction at once, with Undo. */
	function correct<T extends object>(
		id: number,
		choice: Choice,
		{ before, text, refused, send, takeBack, lost }: Correction<T>
	): void {
		let undone = false;
		let sent: T | null = lost;
		const undo = () => {
			undone = true;
			const back = async () => (sent ? takeBack(sent) : ('nothing' as const));
			void sendCorrection(id, { ...before, ...choice }, before, back).then((done) =>
				messages.follow(done ? m.move_undone() : refused(), { minor: done })
			);
		};
		const of = messages.show(text, { undo });
		const ask = async () => (sent = await send()) && {};
		void sendCorrection(id, before, choice, ask).then((done) => {
			// The undo speaks for both.
			if (!done && !undone) messages.follow(refused(), { of });
		});
	}
	/** What the server has of the mails whose corrections wait for their answer. */
	// eslint-disable-next-line svelte/prefer-svelte-reactivity -- never read by the template
	const correcting = new Map<number, { stored: Choice; waiting: number }>();
	/**
	 * Shows a choice in the open mail. To call once answered, with what the server stored;
	 * `null`: nothing, and the mail is again as the server has it. `was`: what it has, as
	 * far as the screen knows.
	 */
	function showChoice(id: number, was: Choice, choice: Choice): (stored: Choice | null) => void {
		const mail = correcting.get(id) ?? { stored: {}, waiting: 0 };
		correcting.set(id, mail);
		// Said by the first choice that touches it: the next ones were shown a guess.
		mail.stored = { ...was, ...mail.stored };
		mail.waiting++;
		oncorrected([id], choice);
		return (done) => {
			if (done !== null) Object.assign(mail.stored, done);
			else {
				const { stored } = mail;
				const back = Object.keys(choice).map((name) => [name, stored[name as keyof Choice]]);
				// A later choice still on its way stays on screen.
				oncorrected([id], {
					...(Object.fromEntries(back) as Choice),
					...list.choice(id, list.stamp())
				});
			}
			if (--mail.waiting === 0) correcting.delete(id);
		};
	}
	/** `was`: as for `showChoice`. `false` when the server refused. */
	async function sendCorrection(
		id: number,
		was: Choice,
		choice: Choice,
		ask: () => Promise<Choice | 'nothing' | null>
	): Promise<boolean> {
		const answered = showChoice(id, was, choice);
		const done = await list.correct(id, choice, ask);
		answered(done === 'nothing' ? null : done);
		onstale();
		return done !== null;
	}

	function confirmSelection() {
		const asked = selection.filter(mayConfirm);
		if (asked.length === 0) return;
		leaveSelection();
		confirm(asked);
	}
	/** Confirms that these mails of the junk, listed or not, are spam. They stay there. */
	export function confirm(asked: Correctable[]): void {
		sendSome(asked.filter(mayConfirm), {
			choice: () => ({ spam_confirmed: true }),
			before: () => ({ spam_confirmed: false }),
			send: (ids) => list.confirm(ids, true),
			takeBack: (ids, among) => list.confirm(ids, false, among),
			text: confirmedText,
			endText: confirmEndText,
			undoText: confirmUndoText
		});
	}

	function leaveOutSelection(leftOut: boolean) {
		const asked = selection;
		leaveSelection();
		setLeftOut(asked, leftOut);
	}
	/** Leaves these mails, listed or not, out of the statistics, or counts them again. */
	export function setLeftOut(asked: Countable[], leftOut: boolean): void {
		sendSome(leftOutChanges(asked, leftOut), {
			choice: () => ({ left_out: leftOut }),
			before: () => ({ left_out: !leftOut }),
			send: (ids) => list.leaveOut(ids, leftOut),
			takeBack: (ids, among) => list.leaveOut(ids, !leftOut, among),
			text: (count) => leftOutText(count, leftOut),
			endText: (count, end) => leftOutEndText(count, leftOut, end),
			undoText: leftOutUndoText
		});
	}

	/** What the key settles: the selected mails, otherwise these ones. */
	export function settleKey(mails: Followed[]): void {
		if (selection.length > 0) settleSelection();
		else settle(mails);
	}
	function settleSelection() {
		const asked = settleable(selection);
		if (asked.length === 0) return;
		leaveSelection();
		settle(asked);
	}
	/** Says that nothing more is expected of these mails, listed or not. */
	export function settle(asked: Followed[]): void {
		const mails = asked.flatMap((mail) => {
			const state = followUpOf(mail);
			return state ? [{ id: mail.id, state }] : [];
		});
		const states = new Map(mails.map(({ id, state }) => [id, state]));
		const waiting = mails.every(({ state }) => state === 'waiting');
		sendSome(mails, {
			choice: (id) => ({ [states.get(id)!]: false }),
			before: (id) => ({ [states.get(id)!]: true }),
			send: () => list.settle(mails, true),
			takeBack: (_, among) => list.settle(mails, false, among),
			text: (count) => settledText(count, waiting),
			endText: (count, end) => settleEndText(count, waiting, end),
			undoText: settleUndoText
		});
	}

	type ChoiceOf = (id: number) => Choice;
	interface ForSome {
		choice: ChoiceOf;
		before: ChoiceOf;
		send: (ids: number[]) => Promise<Some>;
		takeBack: (ids: number[], among: Promise<number[]>) => Promise<Some>;
		text: (count: number) => string;
		endText: (asked: number, end: Some) => string | null;
		undoText: (end: Some) => string;
	}
	/** Shows at once what the server may take only for some of the mails; Undo is for those. */
	function sendSome(mails: { id: number }[], what: ForSome): void {
		const ids = mails.map((mail) => mail.id);
		if (ids.length === 0) return;
		const { choice, before } = what;
		let undone = false;
		const sent = answerSome(ids, choice, before, what.send(ids));
		const undo = () => {
			undone = true;
			const changed = sent.then((end) => [...end.changed, ...end.lost, ...(end.others ?? [])]);
			void answerSome(ids, before, choice, what.takeBack(ids, changed)).then((end) =>
				messages.follow(what.undoText(end), { minor: end.failed === 0 })
			);
		};
		const of = messages.show(what.text(ids.length), { undo });
		void sent.then((end) => {
			const text = what.endText(ids.length, end);
			if (undone || text === null) return;
			messages.follow(text, { of, undo: end.changed.length > 0 ? undo : undefined });
		});
	}
	async function answerSome(
		ids: number[],
		choice: ChoiceOf,
		before: ChoiceOf,
		asked: Promise<Some>
	) {
		const answered = ids.map((id) => ({ id, answer: showChoice(id, before(id), choice(id)) }));
		const end = await asked;
		const refused = end.failed > 0 && end.changed.length === 0;
		for (const { id, answer } of answered) answer(refused ? null : choice(id));
		onstale();
		return end;
	}

	/** Moves these mails, listed or not. */
	export function act(to: MoveTarget, asked: Movable[]): void {
		const mails = asked.filter((one) => applies(to, one));
		if (mails.length === 0) return;
		void follow(showMove(mails, to), mails, to);
	}

	/** Accepts the sender of this mail, listed or not: the server takes its mails back. */
	export async function trust(mail: Movable, preview: TrustPreview): Promise<void> {
		const asked = messages.stamp();
		const job = await startTrust(mail.id);
		if (typeof job === 'string') {
			messages.follow(job);
			return;
		}
		// Which others come back is not known here: the list is told when they have moved.
		const mails = preview.rescues_mail ? [mail] : [];
		const count = comingBack(preview);
		const move = showMove(mails, 'inbox', { job, count });
		const undo = async () => {
			const end = await takeBack(move, mails);
			messages.follow(end.refused ? m.trust_undo_failed() : undoText(end), {
				minor: !end.refused && !end.unsure && end.failed === 0
			});
		};
		const of = messages.show(trustedText(preview), { undo: () => void undo(), asked });
		const end = await move.ended;
		const text = trustEndText(preview, end);
		if (text === null) return;
		const some = !preview.trusted || end.unsure || end.failed < count;
		messages.follow(text, { of, undo: some ? () => void undo() : undefined });
		onstale();
	}

	interface Before {
		/** The mail asked for last. */
		id: number | null;
		rows: Mail[];
		at: number;
		mates: Mail[];
	}
	/** Shows a move at once; `started`: as for `list.move`. */
	function showMove(
		mails: Movable[],
		to: MoveTarget,
		started?: { job: number; count: number }
	): Move {
		const before = { id: askedId, rows: list.items, at: list.rowOf(askedId), mates: [] as Mail[] };
		if (before.at >= 0) before.mates = list.mailsOf(before.rows[before.at].id);
		const move = list.move(mails, to, started);
		for (const { id } of mails) onplaced(id, { location: to, folder_path: null });
		leaveAskedMail(before);
		return move;
	}

	/**
	 * The open mail, or the one on its way, left the list: the next one of its conversation
	 * takes its place, else that of the next row, or the list on a phone. `mates`: the mails
	 * of its row, of those before.
	 */
	function leaveAskedMail({ id, rows, at, mates }: Before) {
		if (destroyed || at < 0 || list.rowOf(id) >= 0) return;
		const stays = (mail: Mail) => list.rowOf(mail.id) >= 0;
		const place = mates.findIndex((mail) => mail.id === id);
		const next =
			mates.slice(place + 1).find(stays) ??
			mates.find(stays) ??
			rows.slice(at + 1).find(stays) ??
			rows.slice(0, at).findLast(stays);
		if (next && twoPanes.current) {
			// The next key is for it, even before it is there.
			current = next.id;
			onopen(next, 'next');
		} else onclose();
	}

	async function follow(move: Move, mails: Movable[], to: MoveTarget) {
		const undo = () => void putBack(move, mails);
		const of = messages.show(movedText(to, mails.length), { undo });
		const end = await move.ended;
		const text = endText(to, mails.length, end);
		if (text === null) return;
		const some = end.unsure || end.failed < mails.length;
		messages.follow(text, { of, undo: some ? undo : undefined });
		onstale();
	}

	async function putBack(move: Move, mails: Movable[]) {
		const end = await takeBack(move, mails);
		messages.follow(undoText(end), { minor: !end.unsure && end.failed === 0 });
	}
	async function takeBack(move: Move, mails: Movable[], after?: Promise<unknown>) {
		const ended = move.undo(after);
		for (const { id, location, folder_path } of mails) onplaced(id, { location, folder_path });
		const end = await ended;
		if (end.unsure || end.failed > 0) onstale();
		return end;
	}

	async function refresh() {
		leaveSelection();
		pane?.scrollTo(0, 0);
		window.scrollTo(0, 0);
		await list.refresh();
	}

	const count = $derived(
		grouped
			? list.total === 1
				? m.inbox_conversations_one()
				: m.inbox_conversations({ count: formatNumber(list.total, locale.current) })
			: list.total === 1
				? m.inbox_count_one()
				: m.inbox_count({ count: formatNumber(list.total, locale.current) })
	);
	const noAccount = $derived(accounts.data !== null && accounts.data.accounts.length === 0);
</script>

<svelte:window onkeydown={windowKey} />

{#snippet searchField()}
	<div class="search">
		<SearchField
			bind:this={field}
			bind:value={line}
			label={m.search_label()}
			placeholder={m.search_placeholder()}
			error={searchError && searchErrorText(searchError)}
			onsubmit={submitSearch}
			oninput={() => (searchError = null)}
			onleave={leaveSearch}
			helpLabel={m.search_help()}
		>
			{#snippet help()}<SearchHelp />{/snippet}
		</SearchField>
	</div>
{/snippet}

<div
	class="list"
	id="mail-list"
	style:--bar="{barHeight}px"
	bind:this={pane}
	{hidden}
	{onfocusin}
	{onfocusout}
>
	<!-- On a phone it leaves with the first mails: what stays in sight must stay small. -->
	{#if narrow.current}{@render searchField()}{/if}
	<div class="top" bind:offsetHeight={barHeight}>
		{#if selecting}
			<div class="bar tight" role="toolbar" aria-label={m.inbox_select()}>
				<Checkbox
					label={allSelected ? m.inbox_unselect_all() : m.inbox_select_all()}
					hideLabel
					checked={allSelected}
					onchange={(on: boolean) => {
						selected.clear();
						if (on) for (const { id } of list.items) if (!isPicked(id)) toggle(id);
					}}
				/>
				<span class="title" role="status">
					{m.inbox_selected({ count: formatNumber(picks.length, locale.current) })}
				</span>
				<MoveButton to="archive" mails={selection} onmove={actSelection} />
				<IconButton
					label={makesRead ? m.inbox_mark_read() : m.inbox_mark_unread()}
					icon={makesRead ? MailOpen : MailIcon}
					disabled={selection.length === 0}
					onclick={markSelection}
				/>
				<MoveButton to="trash" mails={selection} onmove={actSelection} />
				<MoveMenu
					mails={selection}
					onmove={actSelection}
					onlock={lockSelection}
					onconfirm={confirmSelection}
					onleaveout={leaveOutSelection}
					onsettle={settleSelection}
				/>
				<IconButton label={m.inbox_select_done()} icon={X} onclick={leaveSelection} />
			</div>
		{:else}
			<div class="bar">
				<div class="title">
					<h1>{m.inbox_title()}</h1>
					<span class="count" role="status">{list.loaded ? count : ''}</span>
				</div>
				<FiltersPanel
					{filters}
					{tags}
					{accounts}
					{folders}
					total={list.loaded ? list.total : null}
					{grouped}
					onchange={show}
				/>
				<IconButton
					label={m.inbox_group()}
					icon={grouped ? MessagesSquare : MessageSquare}
					pressed={grouped}
					onclick={() => group(!grouped)}
				/>
				<IconButton
					label={m.inbox_select()}
					icon={ListChecks}
					disabled={list.items.length === 0}
					onclick={() => (selecting = true)}
				/>
			</div>
		{/if}
		{#if !narrow.current}{@render searchField()}{/if}
		<ul class="chips" aria-label={m.filters_active()}>
			{#each chips as { name, without, quiet }, index (index)}
				<li>
					<Chip
						label={name}
						{quiet}
						removeLabel={m.filters_remove({ name })}
						onremove={without ? () => show(without) : undefined}
					/>
				</li>
			{/each}
		</ul>
		<!-- In the bar: whoever is far down the list must see it. -->
		{#if list.outdated}
			<div class="outdated"><Button onclick={refresh}>{m.inbox_outdated()}</Button></div>
		{/if}
	</div>

	{#if list.failed}
		<div class="notice">
			<ErrorMessage>{m.inbox_failed()}</ErrorMessage>
			<Button onclick={() => void list.refresh()}>{m.inbox_retry()}</Button>
		</div>
	{/if}

	{#if list.items.length > 0}
		<!-- The keys are those of the mails inside, which take the focus. -->
		<!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
		<div
			class="feed"
			role="feed"
			aria-label={m.inbox_title()}
			aria-busy={list.loading || list.loadingMore}
			bind:this={feed}
			{onkeydown}
		>
			{#each list.items as mail, index (mail.id)}
				{@const picked = isPicked(mail.id)}
				{@const mails = list.mailsOf(mail.id)}
				<!-- A press anywhere on the row is a shortcut for its checkbox. -->
				<!-- svelte-ignore a11y_no_noninteractive_tabindex, a11y_click_events_have_key_events, a11y_no_noninteractive_element_interactions -->
				<article
					data-id={mail.id}
					tabindex={index === active ? 0 : -1}
					aria-labelledby="mail-{mail.id} mail-{mail.id}-subject"
					aria-posinset={index + 1}
					aria-setsize={Math.max(list.total, list.items.length)}
					aria-current={mails.some((one) => one.id === openId) ? 'true' : undefined}
					class:selecting
					class:picked={selecting && picked}
					onclick={(event) => {
						const on = (event.target as Element).closest('label, button');
						if (selecting) {
							if (!on) toggle(mail.id);
						} else if (!on) openRow(index, 'click');
					}}
				>
					{#if selecting}
						<Checkbox
							label={m.mail_select({ subject: mail.subject || m.mail_no_subject() })}
							hideLabel
							tabindex={index === active ? 0 : -1}
							checked={picked}
							onchange={() => toggle(mail.id)}
						/>
					{/if}
					<MailRow
						{mails}
						conversation={list.conversationOf(mail.id)}
						tags={known.tags}
						{now}
						nameId="mail-{mail.id}"
						moved={list.movedHere(mail)}
					/>
					<!-- A finger cannot see it before pressing it: it goes through the selection. -->
					{#if !selecting && !narrow.current && hovers.current}
						<span class="actions">
							<MoveButton
								to="archive"
								{mails}
								tabindex={index === active ? 0 : -1}
								onmove={(to: MoveTarget) => act(to, mails)}
							/>
							<IconButton
								label={mails.some(isUnread) ? m.inbox_mark_read() : m.inbox_mark_unread()}
								icon={mails.some(isUnread) ? MailOpen : MailIcon}
								tabindex={index === active ? 0 : -1}
								onclick={() => markRow(mails)}
							/>
							<IconButton
								label={makesLocked(mails) ? m.lock_lock() : m.lock_unlock()}
								icon={makesLocked(mails) ? Lock : LockOpen}
								aria-disabled={mails.every((one) => one.gone)}
								tabindex={index === active ? 0 : -1}
								onclick={() => lock(makesLocked(mails), mails)}
							/>
						</span>
					{/if}
				</article>
			{/each}
		</div>
		{#if list.moreFailed}
			<div class="notice"><ErrorMessage>{m.inbox_failed()}</ErrorMessage></div>
		{/if}
		{#if list.hasMore}
			<div class="more">
				<Button disabled={list.loadingMore} onclick={() => void list.more()}>
					{list.loadingMore ? m.inbox_loading_more() : m.inbox_more()}
				</Button>
			</div>
		{/if}
	{:else if list.loading || list.loadingMore}
		<p class="empty" role="status">{m.inbox_loading()}</p>
	{:else if list.loaded && noAccount}
		<div class="empty">
			<p>{m.inbox_no_account()}</p>
			<!-- eslint-disable-next-line svelte/no-navigation-without-resolve -->
			<a href="/settings">{m.inbox_connect()}</a>
		</div>
	{:else if list.loaded}
		<div class="empty">
			<p>{isStart(filters) ? m.inbox_empty_start() : m.inbox_empty()}</p>
			{#if !isStart(filters)}
				<Button onclick={() => show(START)}>{m.inbox_clear_filters()}</Button>
			{/if}
		</div>
	{/if}
</div>
<Shortcuts bind:open={shortcuts} />

<style>
	.list {
		width: 100%;
		max-width: 48rem;
		margin: 0 auto;
		padding: 0 1.125rem 1.75rem;
	}
	/* Its own pane, as wide as the page says. */
	@media (min-width: 900px) {
		.list {
			width: auto;
			max-width: none;
			min-width: 0;
			margin: 0;
			overflow-y: auto;
		}
	}
	/* Stays in sight: the selection acts on mails far down the list. */
	.top {
		position: sticky;
		z-index: 4;
		top: 0;
		margin-inline: -0.5rem;
		padding: 0.75rem 0.5rem 0.625rem;
		border-bottom: 1px solid var(--line);
		background: var(--bg);
	}
	.bar {
		display: flex;
		align-items: center;
		gap: 0.375rem;
		min-height: var(--control);
	}
	.title {
		display: flex;
		flex: 1;
		flex-wrap: wrap;
		align-items: baseline;
		gap: 0 0.625rem;
		min-width: 0;
	}
	span.title {
		padding-left: 0.375rem;
		font-weight: 600;
	}
	h1 {
		font-size: 1.5rem;
	}
	.count {
		color: var(--mute);
	}
	.search {
		margin-top: 0.5rem;
	}
	@media (max-width: 599.98px) {
		.search {
			margin-top: 0.75rem;
		}
	}
	.chips {
		display: flex;
		flex-wrap: wrap;
		gap: 0.375rem;
		margin: 0.5rem 0 0;
		padding: 0;
		list-style: none;
	}
	li {
		min-width: 0;
		max-width: 100%;
	}
	article {
		position: relative;
		display: flex;
		align-items: flex-start;
		gap: 0.75rem;
		padding: var(--row-y) 0.5rem;
		margin-inline: -0.5rem;
		border-bottom: 1px solid var(--line);
		/* What takes the focus must not hide under the bar. */
		scroll-margin-top: calc(var(--bar) + 0.5rem);
	}
	article:focus-visible {
		outline-offset: -2px;
	}
	article > :global(.mail) {
		flex: 1;
	}
	article {
		background: var(--bg);
		cursor: pointer;
	}
	/* The box at the height of the first line, on a target as tall as a control. */
	.selecting > :global(label) {
		margin: calc((1.45em - var(--control)) / 2) 0;
	}
	.picked,
	article[aria-current] {
		background: var(--sel);
	}
	/* Over the end of the row: hidden, it takes no width from the text; shown, it moves nothing. */
	.actions {
		position: absolute;
		/* The whole height, so that no line of text is cut in two; the focus ring stays. */
		inset: 2px 2px 2px auto;
		display: flex;
		align-items: center;
		padding: 0 0.375rem 0 1.5rem;
		background: inherit;
		mask-image: linear-gradient(to right, transparent, black 1.5rem);
		opacity: 0;
	}
	/* Not with the row alone: the current one would keep its text covered. */
	.actions:focus-within {
		opacity: 1;
	}
	@media (hover: hover) {
		article:hover {
			background: var(--sel);
		}
		article:hover .actions {
			opacity: 1;
		}
	}
	.outdated {
		display: grid;
		justify-content: center;
		margin-top: 0.5rem;
	}
	.notice,
	.empty {
		display: grid;
		justify-items: center;
		gap: 0.75rem;
		padding: 1rem 0;
		text-align: center;
	}
	.empty {
		padding: 3rem 0;
		color: var(--mute);
	}
	a {
		color: var(--ink);
		font-weight: 600;
	}
	.more {
		display: grid;
		justify-content: center;
		padding: 1.25rem 0;
	}
	@media (max-width: 599.98px) {
		/* Room for the number, beside six controls. */
		.tight {
			gap: 0;
		}
		.list {
			padding-inline: 0.875rem;
		}
	}
</style>

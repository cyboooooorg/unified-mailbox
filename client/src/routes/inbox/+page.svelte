<script lang="ts">
	import { onMount, untrack } from 'svelte';
	import { goto } from '$app/navigation';
	import { page } from '$app/state';
	import { m } from '#lib/paraglide/messages.js';
	import PageTitle from '../../lib/nav/PageTitle.svelte';
	import HistoryDialog from '../../lib/audit/HistoryDialog.svelte';
	import { api } from '../../lib/api/app';
	import type { components } from '../../lib/api/schema';
	import { events } from '../../lib/events/hub.svelte';
	import { clampWidth, loadWidth, saveWidth } from '../../lib/inbox/list-width';
	import MailList from '../../lib/inbox/MailList.svelte';
	import type { Choice, Mail, Switch } from '../../lib/inbox/list.svelte';
	import Splitter from '../../lib/inbox/Splitter.svelte';
	import { mayCorrect, type Correctable } from '../../lib/moves/corrections';
	import { SETTLE_KEY, type Followed } from '../../lib/moves/follow-up';
	import type { Countable } from '../../lib/moves/left-out';
	import { LOCK_KEY, type Lockable } from '../../lib/moves/locks';
	import { MUTE_KEY } from '../../lib/moves/mutes';
	import {
		MOVE_KEYS,
		placedAt,
		type Movable,
		type MoveTarget,
		type Place
	} from '../../lib/moves/moves';
	import type { TrustPreview } from '../../lib/moves/trust';
	import TrustSender from '../../lib/moves/TrustSender.svelte';
	import { openMail, withMail } from '../../lib/reader/address';
	import { attachmentsApi } from '../../lib/reader/attachments-api';
	import { createAttachments } from '../../lib/reader/attachments.svelte';
	import { createConversation } from '../../lib/reader/conversation.svelte';
	import Reader from '../../lib/reader/Reader.svelte';
	import { createReader } from '../../lib/reader/reader.svelte';
	import { messages } from '../../lib/ui';
	import { twoPanes } from '../../lib/ui/width.svelte';

	type Schemas = components['schemas'];

	let windowWidth = $state(window.innerWidth);
	/** What was chosen, which a narrow window does not overwrite. */
	let chosen = $state(loadWidth());
	const width = $derived(clampWidth(chosen, windowWidth));

	function resize(asked: number) {
		chosen = clampWidth(asked, windowWidth);
		saveWidth(chosen);
	}

	const openId = $derived(openMail(new URLSearchParams(page.url.search)));

	/** The requests for facts, and the latest one whose answer the list was given. */
	let asked = 0;
	let told = 0;

	const reader = createReader({
		fetchFacts: async (id) => {
			const since = list?.stamp() ?? 0;
			const mine = ++asked;
			const { data, response } = await api.GET('/api/v1/mails/{id}', { params: { path: { id } } });
			if (!data) return response.status === 404 ? 'missing' : null;
			if (mine > told) {
				told = mine;
				list?.learn(data, since);
			}
			// The list knows the choices the server does not have yet.
			const place = list?.placeOf(id, since);
			return { ...(place ? placedAt(data, place) : data), ...list?.choice(id, since) };
		},
		openView: async (id) => {
			const { data, response } = await api.POST('/api/v1/mails/{id}/view', {
				params: { path: { id } }
			});
			if (data) return data;
			if (response.status === 403) return 'refused';
			return [404, 409].includes(response.status) ? 'missing' : null;
		},
		now: () => Date.now()
	});
	const attachments = createAttachments(attachmentsApi);
	const conversation = createConversation({
		fetch: async (id) => {
			const { data, response } = await api.GET('/api/v1/mails/{id}/conversation', {
				params: { path: { id } }
			});
			return data ?? (response.status === 404 ? 'missing' : null);
		}
	});

	let list = $state<{
		readerKey(event: KeyboardEvent): void;
		setRead(id: number, read: boolean): Promise<void>;
		setTag(mail: Correctable, tag: string): void;
		setPhishing(mail: Correctable, phishing: boolean): void;
		setLeftOut(asked: Countable[], leftOut: boolean): void;
		confirm(mails: Correctable[]): void;
		settle(asked: Followed[]): void;
		settleKey(mails: Followed[]): void;
		learn(mail: Pick<Mail, 'id' | Switch>, since: number): void;
		stamp(): number;
		choice(id: number, since: number): Choice;
		placeOf(id: number, since: number): Place | undefined;
		act(to: MoveTarget, mails: Movable[]): void;
		actKey(to: MoveTarget, mails: Movable[]): void;
		lock(locked: boolean, mails: Lockable[]): void;
		lockKey(mails: Lockable[]): void;
		mute(id: number, muted: boolean): Promise<void>;
		muteKey(mails: Pick<Mail, 'id' | 'muted'>[]): void;
		trust(mail: Movable, preview: TrustPreview): Promise<void>;
		names(): { accounts: Schemas['AccountDto'][]; tags: Schemas['TagDto'][] };
	}>();

	const names = $derived(list?.names());
	const account = $derived(
		names?.accounts.find((one) => one.id === reader.facts?.account_id)?.email ?? null
	);
	/** The list of tags of the open mail is open. */
	let tagOpen = $state(false);
	let historyOpen = $state(false);
	let trustSender = $state<{ ask(mail: Movable): Promise<void> }>();
	let pane = $state<HTMLElement>();
	/** The subject of the open mail is to take the focus. */
	let focus = $state(false);
	/** The keyboard opened it: the focus follows. */
	let byKey = false;
	type How = 'click' | 'key' | 'move' | 'next' | 'thread';
	/** The mail asked for last, until it is there. */
	let wanted = $state.raw<{ id: number; how: How; byKey: boolean } | null>(null);
	/** The mail on its way: until it is there, `page.state` tells of the one before. */
	let coming: Promise<void> | null = null;
	/**
	 * Goes up when a click or Enter opens a mail: a close asked for before is dropped. `j` and
	 * `k` only move in the list that comes back.
	 */
	let choices = 0;
	/** The list is on its way back: a second press would leave the app. */
	let closing = false;

	$effect(() => {
		const id = openId;
		untrack(() => {
			closing = false;
			historyOpen = false;
			reader.open(id);
			pane?.scrollTo(0, 0);
			// In one pane the list is out of sight: whatever had the focus is gone.
			// A key pressed since moved the focus to the row of a newer one.
			const passed = wanted !== null && wanted.id !== id;
			focus = id !== null && ((byKey && !passed) || !twoPanes.current);
			byKey = false;
		});
	});

	// The list leaves the screen, and the focus with it.
	let wide = twoPanes.current;
	$effect(() => {
		const now = twoPanes.current;
		untrack(() => {
			if (wide && !now && openId !== null) focus = true;
			wide = now;
		});
	});

	const plain = (event: KeyboardEvent) => !(event.ctrlKey || event.metaKey || event.altKey);

	/** After a press on the facts or the text of a mail, the focus is on nothing. */
	function windowKey(event: KeyboardEvent) {
		const nowhere = event.target === document.body || event.target === document.documentElement;
		if (!nowhere || event.defaultPrevented) return;
		if (openId !== null || wanted !== null) readerKey(event);
		// The last mail of the list took the focus with it.
		else if (event.key === 'z' && plain(event) && messages.current?.undo) {
			event.preventDefault();
			messages.undo();
		}
	}

	/** By the address, so that a link and Back restore it. */
	function open(mail: Pick<Mail, 'id'>, how: How) {
		if (how !== 'move' && how !== 'next') choices++;
		if (wanted === null && mail.id === openId) {
			if (how === 'key') focus = true;
			return;
		}
		// The button pressed leaves with its mail.
		const inside = pane?.contains(document.activeElement) ?? false;
		const asked = how === 'key' || how === 'thread' || (how === 'next' && inside);
		wanted = { id: mail.id, how, byKey: asked };
		coming ??= bring();
	}

	/** One mail at a time, up to the last one asked for: those between are skipped. */
	async function bring() {
		while (wanted) {
			const asked = wanted;
			if (asked.id !== openId) await show(asked);
			else if (asked.byKey) focus = true;
			// Not there: something else took the screen, and keeps it.
			if (wanted === asked || openId !== asked.id) wanted = null;
		}
		coming = null;
	}

	async function show({ id, how, byKey: asked }: { id: number; how: How; byKey: boolean }) {
		byKey = asked;
		const first = openId === null;
		// A fixed app path: there is nothing to resolve against a base.
		// eslint-disable-next-line svelte/no-navigation-without-resolve
		const going = goto(`/inbox${withMail(page.url.search, id)}`, {
			reset: false,
			// From one mail of the list to another, one Back is still enough. From the conversation,
			// Back returns to the mail that led there.
			replace: !first && how !== 'thread',
			state: first ? { aboveList: 1 } : how === 'thread' ? oneMore() : { ...page.state },
			persistState: true
		});
		await Promise.resolve(going).catch(() => {});
	}

	/** One more entry above the list, or above the mail that an address opened. */
	function oneMore(): App.PageState {
		const { aboveList, aboveMail = 0 } = page.state;
		return aboveList ? { aboveList: aboveList + 1 } : { aboveMail: aboveMail + 1 };
	}

	function toList() {
		// eslint-disable-next-line svelte/no-navigation-without-resolve
		void goto(`/inbox${withMail(page.url.search, null)}`, { reset: false, replace: true });
	}

	/** Going back to the mail that an address opened, which the list then replaces. */
	let leaving = false;
	$effect(() => {
		const { aboveMail } = page.state;
		untrack(() => {
			if (!leaving || aboveMail) return;
			leaving = false;
			toList();
		});
	});

	async function close() {
		if ((openId === null && !coming) || closing) return;
		const at = choices;
		// How far back the list lies is known once the mail is there.
		while (coming) await coming;
		if (openId === null || closing || at !== choices) return;
		closing = true;
		const { aboveList, aboveMail } = page.state;
		if (aboveList) history.go(-aboveList);
		else if (aboveMail) {
			leaving = true;
			history.go(-aboveMail);
		} else toList();
	}

	/**
	 * A key from the open mail: `u`, `v`, `m`, `d` and the moves act on it, even when the list
	 * does not show it. Once another one was asked for, the keys are for that one, or for
	 * nothing when the list does not hold it: what it is, is not known yet.
	 */
	function readerKey(event: KeyboardEvent) {
		const passed = wanted !== null && wanted.id !== openId;
		if (!plain(event) || !reader.facts || passed) return list?.readerKey(event);
		if (event.key === 'u') {
			event.preventDefault();
			if (!reader.gone) void list?.setRead(reader.facts.id, reader.facts.is_read === false);
		} else if (Object.hasOwn(MOVE_KEYS, event.key)) {
			event.preventDefault();
			if (!event.repeat)
				list?.actKey(MOVE_KEYS[event.key], [{ ...reader.facts, gone: reader.gone }]);
		} else if (event.key === LOCK_KEY) {
			event.preventDefault();
			if (!event.repeat) list?.lockKey([{ ...reader.facts, gone: reader.gone }]);
		} else if (event.key === MUTE_KEY) {
			event.preventDefault();
			if (!event.repeat) list?.muteKey([reader.facts]);
		} else if (event.key === SETTLE_KEY) {
			event.preventDefault();
			if (!event.repeat) list?.settleKey([reader.facts]);
		} else list?.readerKey(event);
	}

	/** The buttons of the open mail are about it alone, whatever is selected. */
	function move(to: MoveTarget) {
		if (reader.facts) list?.act(to, [{ ...reader.facts, gone: reader.gone }]);
	}

	function lock(locked: boolean) {
		if (reader.facts) list?.lock(locked, [{ ...reader.facts, gone: reader.gone }]);
	}

	/** The open mail, as the actions of the list take it. */
	const opened = () => reader.facts && { ...reader.facts, gone: reader.gone };

	function tagKey() {
		// The list of tags is that of the mail on screen, about to be replaced.
		if (wanted !== null) return;
		const mail = opened();
		if (mail && mayCorrect(mail) && names?.tags.length) tagOpen = true;
	}

	function reload() {
		reader.reload();
		conversation.reload();
	}

	onMount(() =>
		events.subscribe({
			onConnect: reload,
			onEvent: (event) => {
				if (event.type === 'mails_changed') reload();
			}
		})
	);
</script>

<PageTitle title={m.inbox_title()} />
<svelte:window bind:innerWidth={windowWidth} onkeydown={windowKey} />

<!-- The list stays the same component in one pane and in two, open mail or not. -->
<main data-panes style:--list-width="{width}px">
	<MailList
		bind:this={list}
		{openId}
		askedId={wanted?.id ?? openId}
		hidden={openId !== null && !twoPanes.current}
		onopen={open}
		onclose={close}
		onmarked={(ids: number[], read: boolean) => {
			if (openId !== null && ids.includes(openId)) reader.setRead(read);
		}}
		onlocked={(ids: number[], locked: boolean) => {
			if (openId !== null && ids.includes(openId)) reader.setLocked(locked);
		}}
		onmuted={(ids: number[], muted: boolean) => {
			if (openId !== null && ids.includes(openId)) reader.setMuted(muted);
		}}
		oncorrected={(ids: number[], choice: Choice) => {
			if (openId !== null && ids.includes(openId)) reader.correct(choice);
		}}
		ontagkey={tagKey}
		onstale={() => reader.reload()}
		onplaced={(id: number, place: Place) => {
			if (id === openId) reader.setPlace(place);
		}}
	/>
	{#if twoPanes.current}
		<Splitter
			{width}
			max={clampWidth(Infinity, windowWidth)}
			controls="mail-list"
			onresize={resize}
		/>
	{/if}
	{#if twoPanes.current || openId !== null}
		<!-- The keys of the list work from the open mail too. -->
		<!-- svelte-ignore a11y_no_static_element_interactions -->
		<div class="reader" bind:this={pane} onkeydown={readerKey}>
			{#if openId !== null}
				<Reader
					{reader}
					{attachments}
					{conversation}
					{focus}
					onfocused={() => (focus = false)}
					{account}
					tags={names?.tags ?? []}
					onclose={close}
					onmark={(read: boolean) => void list?.setRead(openId, read)}
					onmove={move}
					ontrust={() => {
						const mail = opened();
						if (mail) void trustSender?.ask(mail);
					}}
					onlock={lock}
					onmute={(muted: boolean) => void list?.mute(openId, muted)}
					bind:tagOpen
					ontag={(tag: string) => {
						const mail = opened();
						if (mail) list?.setTag(mail, tag);
					}}
					onphishing={(phishing: boolean) => {
						const mail = opened();
						if (mail) list?.setPhishing(mail, phishing);
					}}
					onconfirm={() => {
						const mail = opened();
						if (mail) list?.confirm([mail]);
					}}
					onleaveout={(leftOut: boolean) => {
						const mail = opened();
						if (mail) list?.setLeftOut([mail], leftOut);
					}}
					onsettle={() => {
						if (reader.facts) list?.settle([reader.facts]);
					}}
					onhistory={() => (historyOpen = true)}
					onopen={(id: number) => open({ id }, 'thread')}
					onkey={readerKey}
				/>
				<TrustSender
					bind:this={trustSender}
					id={openId}
					onaccept={(mail: Movable, preview: TrustPreview) => void list?.trust(mail, preview)}
				/>
				<HistoryDialog bind:open={historyOpen} id={openId} tags={names?.tags ?? []} />
			{:else}
				<p class="choose">{m.inbox_choose()}</p>
			{/if}
		</div>
	{/if}
</main>

<style>
	@media (min-width: 900px) {
		main {
			display: grid;
			flex: 1;
			grid-template-columns: var(--list-width) 1px minmax(0, 1fr);
			grid-template-rows: minmax(0, 1fr);
			min-height: 0;
			border-top: 1px solid var(--line);
		}
	}
	.reader {
		min-width: 0;
		padding: 0 1.125rem 1.75rem;
	}
	@media (max-width: 599.98px) {
		.reader {
			display: flex;
			flex: 1;
			flex-direction: column;
			padding: 0 0.875rem;
		}
	}
	@media (max-width: 899.98px) {
		main {
			display: flex;
			flex: 1;
			flex-direction: column;
		}
	}
	@media (min-width: 900px) {
		.reader {
			display: flex;
			flex-direction: column;
			overflow-y: auto;
			padding-inline: 1.5rem;
		}
	}
	.choose {
		margin: auto;
		color: var(--mute);
		text-align: center;
	}
</style>

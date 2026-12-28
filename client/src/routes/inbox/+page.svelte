<script lang="ts">
	import { onMount, untrack } from 'svelte';
	import { goto } from '$app/navigation';
	import { page } from '$app/state';
	import { m } from '#lib/paraglide/messages.js';
	import { api } from '../../lib/api/app';
	import { events } from '../../lib/events/hub.svelte';
	import { clampWidth, loadWidth, saveWidth } from '../../lib/inbox/list-width';
	import MailList from '../../lib/inbox/MailList.svelte';
	import type { Mail } from '../../lib/inbox/list.svelte';
	import Splitter from '../../lib/inbox/Splitter.svelte';
	import { openMail, withMail } from '../../lib/reader/address';
	import Reader from '../../lib/reader/Reader.svelte';
	import { createReader } from '../../lib/reader/reader.svelte';
	import { twoPanes } from '../../lib/ui/width.svelte';

	let windowWidth = $state(window.innerWidth);
	/** What was chosen, which a narrow window does not overwrite. */
	let chosen = $state(loadWidth());
	const width = $derived(clampWidth(chosen, windowWidth));

	function resize(asked: number) {
		chosen = clampWidth(asked, windowWidth);
		saveWidth(chosen);
	}

	const openId = $derived(openMail(new URLSearchParams(page.url.search)));

	const reader = createReader({
		fetchFacts: async (id) => {
			const { data, response } = await api.GET('/api/v1/mails/{id}', { params: { path: { id } } });
			return data ?? (response.status === 404 ? 'missing' : null);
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

	let list = $state<{ readerKey(event: KeyboardEvent): void }>();
	let pane = $state<HTMLElement>();
	/** Each new value moves the focus to the subject of the open mail. */
	let focus = $state(0);
	/** The keyboard opened it: the focus follows. */
	let byKey = false;
	/** The list is on its way back: a second press would leave the app. */
	let closing = false;

	$effect(() => {
		const id = openId;
		untrack(() => {
			closing = false;
			reader.open(id);
			pane?.scrollTo(0, 0);
			// In one pane the list is out of sight: whatever had the focus is gone.
			if (id !== null && (byKey || !twoPanes.current)) focus++;
			byKey = false;
		});
	});

	/** By the address, so that a link and Back restore it. */
	function open(mail: Mail, how: 'click' | 'key' | 'move') {
		if (mail.id === openId) {
			if (how === 'key') focus++;
			return;
		}
		byKey = how === 'key';
		const first = openId === null;
		// A fixed app path: there is nothing to resolve against a base.
		// eslint-disable-next-line svelte/no-navigation-without-resolve
		void goto(`/inbox${withMail(page.url.search, mail.id)}`, {
			reset: false,
			// From one mail to another, one Back is still enough.
			replace: !first,
			state: first ? { fromList: true } : { ...page.state },
			persistState: true
		});
	}

	function close() {
		if (openId === null || closing) return;
		closing = true;
		if (page.state.fromList) history.back();
		else {
			// eslint-disable-next-line svelte/no-navigation-without-resolve
			void goto(`/inbox${withMail(page.url.search, null)}`, { reset: false, replace: true });
		}
	}

	onMount(() =>
		events.subscribe({
			onConnect: () => reader.reload(),
			onEvent: (event) => {
				if (event.type === 'mails_changed') reader.reload();
			}
		})
	);
</script>

<svelte:head>
	<title>{m.inbox_title()} – {m.app_title()}</title>
</svelte:head>
<svelte:window bind:innerWidth={windowWidth} />

<!-- The list stays the same component in one pane and in two, open mail or not. -->
<main data-panes style:--list-width="{width}px">
	<MailList
		bind:this={list}
		{openId}
		hidden={openId !== null && !twoPanes.current}
		onopen={open}
		onclose={close}
		onmarked={(ids: number[], read: boolean) => {
			if (openId !== null && ids.includes(openId)) reader.setRead(read);
		}}
		onrefused={() => reader.reload()}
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
		<div class="reader" bind:this={pane} onkeydown={(event) => list?.readerKey(event)}>
			{#if openId !== null}
				<Reader {reader} {focus} onclose={close} />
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
			padding-inline: 0.875rem;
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

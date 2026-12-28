<script lang="ts">
	import { onMount } from 'svelte';
	import { m } from '#lib/paraglide/messages.js';
	import { api } from '../lib/api/app';
	import { events } from '../lib/events/hub.svelte';
	import { grouped } from '../lib/home/grouped';
	import Home from '../lib/home/Home.svelte';
	import { loadHome, type HomeData } from '../lib/home/load';
	import PageTitle from '../lib/nav/PageTitle.svelte';
	import { createReloadSync, type Loaded } from '../lib/status/sync';

	const CHANGES = ['mails_changed', 'tags_changed', 'accounts_changed', 'sync_changed'];

	let home = $state<Loaded<HomeData>>({ data: null, failed: false });
	const sync = createReloadSync(
		() => loadHome(api, new Date()),
		(state) => (home = state)
	);

	onMount(() => {
		const changes = grouped(() => sync.changed());
		void sync.load();
		const leave = events.subscribe({
			onConnect: changes.soon,
			onEvent: ({ type }) => {
				if (CHANGES.includes(type)) changes.soon();
			}
		});
		// The day changes, and "since yesterday" with it. A sleeping device wakes up late: the
		// day is looked at every minute rather than waited for.
		const clock = setInterval(() => {
			if (home.data && home.data.at.toDateString() !== new Date().toDateString()) sync.changed();
		}, 60_000);
		return () => {
			clearInterval(clock);
			changes.stop();
			leave();
		};
	});
</script>

<PageTitle title={m.home_title()} />
<svelte:document
	onvisibilitychange={() => {
		if (document.visibilityState === 'visible') sync.changed();
	}}
/>

<main>
	<Home data={home.data} failed={home.failed} onretry={() => void sync.load()} />
</main>

<style>
	main {
		width: 100%;
		max-width: 40rem;
		margin: 0 auto;
		padding: 1.75rem 1.125rem;
	}
</style>

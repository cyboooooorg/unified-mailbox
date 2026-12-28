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

	/** A request has no end of its own: after this, the load failed. */
	const LOAD_MS = 15_000;
	/** Longer than a reconnection takes when the server is there. */
	const LOST_MS = 5000;

	let home = $state<Loaded<HomeData>>({ data: null, failed: false });
	const sync = createReloadSync(
		async () => {
			let timer: ReturnType<typeof setTimeout> | undefined;
			const late = new Promise<null>((done) => (timer = setTimeout(() => done(null), LOAD_MS)));
			try {
				return await Promise.race([loadHome(api, new Date()), late]);
			} finally {
				clearTimeout(timer);
			}
		},
		(state) => {
			home = state;
			now = new Date();
		}
	);

	/** The minutes pass: a pause ends, "today" becomes yesterday. */
	let now = $state(new Date());

	// Without the stream nobody says that a mail arrived: what is shown may be old.
	let lost = $state(false);
	$effect(() => {
		if (events.state === 'connected') {
			lost = false;
			return;
		}
		const timer = setTimeout(() => (lost = true), LOST_MS);
		return () => clearTimeout(timer);
	});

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
			now = new Date();
			if (home.data && home.data.at.toDateString() !== now.toDateString()) sync.changed();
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
	<Home
		data={home.data}
		failed={home.failed || (lost && home.data !== null)}
		{now}
		onretry={() => void sync.load()}
	/>
</main>

<style>
	main {
		width: 100%;
		max-width: 40rem;
		margin: 0 auto;
		padding: 1.75rem 1.125rem;
	}
</style>

<script lang="ts">
	import { m } from '#lib/paraglide/messages.js';
	import { api } from '../lib/api/app';
	import Codes from '../lib/home/Codes.svelte';
	import Home from '../lib/home/Home.svelte';
	import { loadHome } from '../lib/home/load';
	import PageTitle from '../lib/nav/PageTitle.svelte';
	import { createLiveScreen } from '../lib/status/live.svelte';

	const home = createLiveScreen(
		(at) => loadHome(api, at),
		['mails_changed', 'tags_changed', 'accounts_changed', 'sync_changed']
	);
</script>

<PageTitle title={m.home_title()} />

<main>
	<Codes />
	<Home data={home.data} failed={home.failed} now={home.now} onretry={home.retry} />
</main>

<style>
	main {
		width: 100%;
		max-width: 40rem;
		margin: 0 auto;
		padding: 1.75rem 1.125rem;
	}
</style>

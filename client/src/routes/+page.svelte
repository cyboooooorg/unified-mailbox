<script lang="ts">
	import { m } from '#lib/paraglide/messages.js';
	import { api } from '../lib/api/app';
	import Codes from '../lib/home/Codes.svelte';
	import Home from '../lib/home/Home.svelte';
	import { loadHome } from '../lib/home/load';
	import PageTitle from '../lib/nav/PageTitle.svelte';
	import { createLiveScreen } from '../lib/status/live.svelte';
	import { RESYNC_KIND } from '../lib/sync/resync';

	const home = createLiveScreen(
		(at) => loadHome(api, at),
		['mails_changed', 'tags_changed', 'accounts_changed', 'sync_changed'],
		// The mails gone from a mailbox have no event of their own.
		(event) => event.type === 'job' && event.job.kind === RESYNC_KIND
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

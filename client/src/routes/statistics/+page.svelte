<script lang="ts">
	import ChevronLeft from '@lucide/svelte/icons/chevron-left';
	import { m } from '#lib/paraglide/messages.js';
	import { api } from '../../lib/api/app';
	import PageTitle from '../../lib/nav/PageTitle.svelte';
	import { loadIncluded, saveIncluded } from '../../lib/statistics/included';
	import { loadStatistics } from '../../lib/statistics/load';
	import Statistics from '../../lib/statistics/Statistics.svelte';
	import { createLiveScreen } from '../../lib/status/live.svelte';

	let included = $state(loadIncluded());
	const screen = createLiveScreen(
		(at) => loadStatistics(api, at, included),
		// The last two for Claude: a pause, and the budget.
		['mails_changed', 'tags_changed', 'accounts_changed', 'sync_changed', 'classifier_budget']
	);
	/** The numbers stay on screen until the new ones are there. */
	function include(on: boolean) {
		included = on;
		saveIncluded(on);
		screen.retry();
	}
</script>

<PageTitle title={m.statistics_title()} />

<main>
	<!-- A fixed app path: there is nothing to resolve against a base. -->
	<!-- eslint-disable-next-line svelte/no-navigation-without-resolve -->
	<a href="/"><ChevronLeft size={19} aria-hidden="true" />{m.home_title()}</a>
	<h1>{m.statistics_title()}</h1>
	<Statistics
		data={screen.data}
		failed={screen.failed}
		now={screen.now}
		{included}
		oninclude={include}
		onretry={screen.retry}
	/>
</main>

<style>
	main {
		width: 100%;
		max-width: 60rem;
		margin: 0 auto;
		padding: 1rem 1.125rem 1.75rem;
	}
	a {
		display: inline-flex;
		align-items: center;
		gap: 0.25rem;
		min-height: 2.75rem;
		color: inherit;
		text-underline-offset: 0.2em;
	}
	h1 {
		margin-bottom: 1.5rem;
	}
</style>

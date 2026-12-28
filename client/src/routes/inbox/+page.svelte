<script lang="ts">
	import { m } from '#lib/paraglide/messages.js';
	import { clampWidth, loadWidth, saveWidth } from '../../lib/inbox/list-width';
	import MailList from '../../lib/inbox/MailList.svelte';
	import Splitter from '../../lib/inbox/Splitter.svelte';
	import { twoPanes } from '../../lib/ui/width.svelte';

	let windowWidth = $state(window.innerWidth);
	/** What was chosen, which a narrow window does not overwrite. */
	let chosen = $state(loadWidth());
	const width = $derived(clampWidth(chosen, windowWidth));

	function resize(asked: number) {
		chosen = clampWidth(asked, windowWidth);
		saveWidth(chosen);
	}
</script>

<svelte:head>
	<title>{m.inbox_title()} – {m.app_title()}</title>
</svelte:head>
<svelte:window bind:innerWidth={windowWidth} />

<!-- The list stays the same component in one pane and in two. -->
<main data-panes style:--list-width="{width}px">
	<MailList />
	{#if twoPanes.current}
		<Splitter
			{width}
			max={clampWidth(Infinity, windowWidth)}
			controls="mail-list"
			onresize={resize}
		/>
		<div class="reader">
			<p>{m.inbox_choose()}</p>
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
		display: grid;
		place-content: center;
		overflow-y: auto;
		padding: 1.5rem;
		color: var(--mute);
		text-align: center;
	}
</style>

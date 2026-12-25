<script lang="ts">
	import type { Snippet } from 'svelte';

	interface Props {
		title: string;
		children: Snippet;
	}

	let { title, children }: Props = $props();

	const id = $props.id();
</script>

<section aria-labelledby={id}>
	<h2 {id}>{title}</h2>
	<div>{@render children()}</div>
</section>

<style>
	section {
		padding: 1.75rem 0;
		border-top: 1px solid var(--line);
	}
	h2 {
		margin-bottom: 1.25rem;
	}
	div {
		display: grid;
		gap: 1.625rem;
		min-width: 0;
	}
</style>

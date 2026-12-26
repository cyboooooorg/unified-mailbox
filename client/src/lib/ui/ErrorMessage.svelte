<script lang="ts">
	import type { Snippet } from 'svelte';
	import CircleAlert from '@lucide/svelte/icons/circle-alert';

	interface Props {
		/** `false` when several can show at once: a screen reader would read them all. */
		alert?: boolean;
		children: Snippet;
	}

	let { alert = true, children }: Props = $props();
</script>

<p role={alert ? 'alert' : undefined}>
	<CircleAlert size={19} aria-hidden="true" />
	<span>{@render children()}</span>
</p>

<style>
	p {
		display: flex;
		gap: 0.5rem;
	}
	p > :global(svg) {
		flex: none;
		margin-top: 0.0625rem;
	}
</style>

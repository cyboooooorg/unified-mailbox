<!-- Says that the server only simulates, and leads to the setting. -->
<script lang="ts">
	import { m } from '#lib/paraglide/messages.js';
	import { mode } from '../mode/mode.svelte';

	interface Props {
		/** Across the top of the screen, as on a phone. */
		strip?: boolean;
	}

	let { strip = false }: Props = $props();
</script>

{#if mode.current === 'dry_run'}
	<!-- A fixed app path: there is nothing to resolve against a base. -->
	<!-- eslint-disable-next-line svelte/no-navigation-without-resolve -->
	<a href="/settings#sorting" class:strip aria-label={m.mode_badge_label()}>
		<span>{m.mode_simulation()}</span>
	</a>
{/if}

<style>
	a {
		display: inline-flex;
		align-items: center;
		min-height: var(--control);
		color: var(--on-hl);
		text-decoration: none;
	}
	span {
		padding: 0.125rem 0.625rem;
		/* Drawn by forced colours, which drop the background. */
		border: 1px solid transparent;
		border-radius: calc(var(--radius) * 2);
		background: var(--hl);
		font-size: var(--small);
		font-weight: 600;
	}
	.strip {
		display: flex;
		justify-content: center;
	}
</style>

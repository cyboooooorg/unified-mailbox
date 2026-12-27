<script lang="ts">
	import type { Snippet } from 'svelte';
	import { Tooltip } from 'bits-ui';
	import { hovers } from './width.svelte';

	interface Props {
		text: string;
		/** The element the text is about: it spreads the props it is given. */
		trigger: Snippet<[Record<string, unknown>]>;
	}

	let { text, trigger }: Props = $props();
</script>

<!--
	Bits UI opens it for a mouse and for the keyboard, not for a finger; but a button that
	appears under the finger that just pressed gets a mouse event, and would open it for good.
-->
<Tooltip.Provider delayDuration={400} ignoreNonKeyboardFocus>
	<Tooltip.Root disabled={!hovers.current}>
		<Tooltip.Trigger>
			{#snippet child({ props })}
				{@render trigger(props)}
			{/snippet}
		</Tooltip.Trigger>
		<Tooltip.Portal>
			<Tooltip.Content sideOffset={6} collisionPadding={8}>
				{#snippet child({ wrapperProps, props })}
					<div {...wrapperProps} class="layer">
						<div {...props} role="tooltip" class="tooltip">{text}</div>
					</div>
				{/snippet}
			</Tooltip.Content>
		</Tooltip.Portal>
	</Tooltip.Root>
</Tooltip.Provider>

<style>
	/* Over the inline style of Bits UI, as in floating.css. */
	.layer {
		z-index: 30 !important;
	}
	.tooltip {
		z-index: 30;
		max-width: 20rem;
		padding: 0.25rem 0.5rem;
		border-radius: var(--radius);
		background: var(--ink);
		box-shadow: var(--shadow);
		color: var(--bg);
		font-size: var(--small);
	}
</style>

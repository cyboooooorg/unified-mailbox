<script lang="ts">
	import type { Component, Snippet } from 'svelte';
	import { Popover } from 'bits-ui';
	import Button from './Button.svelte';
	import IconButton from './IconButton.svelte';
	import { narrow } from './width.svelte';
	import './floating.css';

	interface Props {
		/** Names the button, and the panel. */
		label: string;
		/** Makes the button an icon button. */
		icon?: Component<{ size?: number }>;
		/** Makes the button a compact one. */
		compact?: boolean;
		open?: boolean;
		/** Mounted again when the window crosses 600 px: its state belongs to the caller. */
		children: Snippet;
	}

	let { label, icon, compact = false, open = $bindable(false), children }: Props = $props();
</script>

<Popover.Root bind:open>
	<Popover.Trigger>
		{#snippet child({ props })}
			{#if icon}
				<IconButton {...props} {label} {icon} />
			{:else}
				<Button {...props} {compact}>{label}</Button>
			{/if}
		{/snippet}
	</Popover.Trigger>
	<Popover.Portal>
		<!-- The wrapper of Content has a transform: a sheet inside could not be fixed to the window. -->
		{#if narrow.current}
			{#if open}<div class="sheet-scrim"></div>{/if}
			<Popover.ContentStatic aria-label={label} preventScroll>
				{#snippet child({ props })}
					<div {...props} class="floating sheet panel">{@render children()}</div>
				{/snippet}
			</Popover.ContentStatic>
		{:else}
			<Popover.Content aria-label={label} align="start" sideOffset={6} collisionPadding={8}>
				{#snippet child({ wrapperProps, props })}
					<div {...wrapperProps} class="floating-layer">
						<div {...props} class="floating panel">{@render children()}</div>
					</div>
				{/snippet}
			</Popover.Content>
		{/if}
	</Popover.Portal>
</Popover.Root>

<style>
	.panel {
		padding-inline: 1rem;
	}
</style>

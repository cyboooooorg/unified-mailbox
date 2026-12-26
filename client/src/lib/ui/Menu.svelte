<script lang="ts" module>
	export interface MenuItem {
		label: string;
		/** Kept in its place, so that nothing moves from one mail to another. */
		disabled?: boolean;
		onselect: () => void;
	}
</script>

<script lang="ts">
	import type { Component } from 'svelte';
	import { DropdownMenu, mergeProps } from 'bits-ui';
	import Button from './Button.svelte';
	import IconButton from './IconButton.svelte';
	import { narrow } from './width.svelte';
	import './floating.css';

	interface Props {
		label: string;
		/** Makes the button an icon button. */
		icon?: Component<{ size?: number }>;
		items: MenuItem[];
	}

	let { label, icon, items }: Props = $props();

	let open = $state(false);

	/** Once the menu has given the focus back, so that a dialog opened by the item keeps it. */
	function select(item: MenuItem) {
		setTimeout(item.onselect);
	}

	let pressed = false;

	/**
	 * With a mouse, the menu opens on the press and the sheet comes under the
	 * pointer: without this, the release would choose what happens to be there.
	 */
	function release(event: PointerEvent) {
		if (!pressed) event.stopPropagation();
		pressed = false;
	}
</script>

{#snippet list()}
	{#each items as item (item.label)}
		<DropdownMenu.Item disabled={item.disabled} onSelect={() => select(item)}>
			{#snippet child({ props })}
				<div {...props} class="item">{item.label}</div>
			{/snippet}
		</DropdownMenu.Item>
	{/each}
{/snippet}

<DropdownMenu.Root bind:open>
	<DropdownMenu.Trigger>
		{#snippet child({ props })}
			{#if icon}
				<IconButton {...props} {label} {icon} />
			{:else}
				<Button {...props}>{label}</Button>
			{/if}
		{/snippet}
	</DropdownMenu.Trigger>
	<DropdownMenu.Portal>
		<!-- As in Panel: a sheet cannot be inside the wrapper of Content. -->
		{#if narrow.current}
			{#if open}<div class="sheet-scrim"></div>{/if}
			<DropdownMenu.ContentStatic>
				{#snippet child({ props })}
					<div
						{...mergeProps(props, {
							onpointerdowncapture: () => (pressed = true),
							onpointerupcapture: release
						})}
						class="floating sheet"
					>
						{@render list()}
					</div>
				{/snippet}
			</DropdownMenu.ContentStatic>
		{:else}
			<DropdownMenu.Content align="start" sideOffset={6} collisionPadding={8}>
				{#snippet child({ wrapperProps, props })}
					<div {...wrapperProps} class="floating-layer">
						<div {...props} class="floating">{@render list()}</div>
					</div>
				{/snippet}
			</DropdownMenu.Content>
		{/if}
	</DropdownMenu.Portal>
</DropdownMenu.Root>

<style>
	.item {
		display: flex;
		align-items: center;
		min-height: var(--control);
		padding: 0.375rem 0.75rem;
		border-radius: var(--radius);
		cursor: pointer;
	}
	/*
	 * Bits UI moves the focus with the pointer too, so the ring is for the keyboard.
	 * The bar is always there: --sel is too faint alone, and Firefox shows no ring
	 * to someone who opens the menu with the mouse, then uses the arrows.
	 */
	.item:focus {
		background: var(--sel);
		box-shadow: inset 3px 0 var(--accent);
	}
	.item:focus-visible {
		outline-offset: -2px;
	}
	.item[aria-disabled='true'] {
		opacity: 0.5;
		cursor: default;
	}
</style>

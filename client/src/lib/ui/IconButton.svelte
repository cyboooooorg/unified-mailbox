<script lang="ts">
	import type { Component } from 'svelte';
	import type { HTMLButtonAttributes } from 'svelte/elements';
	import { mergeProps } from 'bits-ui';
	import Tooltip from './Tooltip.svelte';

	interface Props extends Omit<HTMLButtonAttributes, 'class' | 'style' | 'type' | 'children'> {
		/** The accessible name, shown as a tooltip too. */
		label: string;
		/** A Lucide icon. */
		icon: Component<{ size?: number }>;
		/** Only for a toggle, whose icon changes with it. */
		pressed?: boolean;
	}

	let { label, icon: Icon, pressed, ...button }: Props = $props();
</script>

<Tooltip text={label}>
	{#snippet trigger(props)}
		<!-- The tooltip repeats the name: describing the button by it would read it twice. -->
		<button
			{...mergeProps(props, button)}
			type="button"
			aria-label={label}
			aria-describedby={undefined}
			aria-pressed={pressed}
		>
			<Icon size={19} />
		</button>
	{/snippet}
</Tooltip>

<style>
	button {
		display: inline-grid;
		place-content: center;
		flex: none;
		width: var(--control);
		height: var(--control);
		padding: 0;
		border: 0;
		border-radius: var(--radius);
		background: none;
		cursor: pointer;
	}
	button[aria-pressed='true'] {
		background: var(--sel);
		box-shadow: inset 0 0 0 1px var(--line);
	}
	button:disabled,
	button[aria-disabled='true'] {
		opacity: 0.4;
		cursor: default;
	}
	@media (hover: hover) {
		button:hover:not(:disabled, [aria-disabled='true']) {
			background: var(--sel);
		}
	}
</style>

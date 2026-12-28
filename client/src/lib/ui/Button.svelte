<script lang="ts">
	import type { Snippet } from 'svelte';
	import type { HTMLButtonAttributes } from 'svelte/elements';

	interface Props extends Omit<HTMLButtonAttributes, 'class' | 'style'> {
		/** `primary`: the one main action of a form or a dialog. */
		variant?: 'primary' | 'quiet';
		type?: 'button' | 'submit';
		/** Looks smaller on a phone, and still catches 44 px: leave 0.75rem between two lines. */
		compact?: boolean;
		children: Snippet;
	}

	let {
		variant = 'quiet',
		type = 'button',
		compact = false,
		children,
		...button
	}: Props = $props();
</script>

<button {...button} {type} class={[variant, { compact }]}>
	{@render children()}
</button>

<style>
	button {
		min-height: var(--control);
		padding: 0.375rem 1rem;
		border: 1px solid var(--line);
		border-radius: var(--radius);
		background: var(--bg);
		font-weight: 600;
		cursor: pointer;
	}
	.primary {
		border-color: var(--accent);
		background: var(--accent);
		color: var(--on-accent);
	}
	button:disabled {
		opacity: 0.5;
		cursor: default;
	}
	@media (max-width: 599.98px) {
		.compact {
			position: relative;
			min-height: 2rem;
			padding: 0.25rem 0.5rem;
			font-size: var(--small);
		}
		/* A finger needs 44 px; the inset starts inside the border. */
		.compact::after {
			position: absolute;
			inset: calc(-0.375rem - 1px) 0;
			content: '';
		}
	}
	@media (hover: hover) {
		.quiet:hover:not(:disabled) {
			background: var(--sel);
		}
	}
</style>

<script lang="ts">
	import type { Snippet } from 'svelte';
	import type { HTMLButtonAttributes } from 'svelte/elements';

	interface Props extends Omit<HTMLButtonAttributes, 'class' | 'style'> {
		/** `primary`: the one main action of a form or a dialog. */
		variant?: 'primary' | 'quiet';
		type?: 'button' | 'submit';
		children: Snippet;
	}

	let { variant = 'quiet', type = 'button', children, ...button }: Props = $props();
</script>

<button {...button} {type} class={variant}>
	{@render children()}
</button>

<style>
	button {
		min-height: var(--control);
		padding: 0.375rem 1rem;
		border: 1px solid var(--mute);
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
	@media (hover: hover) {
		.quiet:hover:not(:disabled) {
			background: var(--sel);
		}
	}
</style>

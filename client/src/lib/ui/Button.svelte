<script lang="ts">
	import type { Snippet } from 'svelte';

	interface Props {
		/** `primary`: the one main action of a form or a dialog. */
		variant?: 'primary' | 'quiet';
		type?: 'button' | 'submit';
		disabled?: boolean;
		onclick?: () => void;
		children: Snippet;
	}

	let { variant = 'quiet', type = 'button', disabled = false, onclick, children }: Props = $props();
</script>

<button {type} {disabled} class={variant} onclick={() => onclick?.()}>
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

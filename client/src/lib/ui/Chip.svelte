<script lang="ts">
	import X from '@lucide/svelte/icons/x';

	interface Props {
		label: string;
		/** The name of the button that removes it. */
		removeLabel?: string;
		/** Without it, the chip only says something: it has no cross. */
		onremove?: () => void;
	}

	let { label, removeLabel, onremove }: Props = $props();
</script>

{#if onremove}
	<button type="button" aria-label={removeLabel} onclick={onremove}>
		<span>{label}</span>
		<X size={15} aria-hidden="true" />
	</button>
{:else}
	<span class="fixed"><span>{label}</span></span>
{/if}

<style>
	button,
	.fixed {
		display: inline-flex;
		align-items: center;
		gap: 0.375rem;
		max-width: 100%;
		min-height: 2rem;
		padding: 0.25rem 0.6875rem;
		border: 1px solid var(--accent);
		border-radius: calc(var(--radius) * 2);
		background: var(--accent);
		color: var(--on-accent);
		font-size: 0.875rem;
		text-align: left;
	}
	button {
		position: relative;
		cursor: pointer;
	}
	.fixed {
		background: none;
		color: var(--ink);
	}
	span > span,
	button > span {
		min-width: 0;
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
	}
	button > :global(svg) {
		flex: none;
	}
	@media (max-width: 599.98px) {
		/* A finger needs 44 px: the chip stays small, what it catches does not. */
		button::after {
			position: absolute;
			inset: -0.375rem 0;
			content: '';
		}
	}
</style>

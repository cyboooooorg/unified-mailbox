<script lang="ts">
	import type { Snippet } from 'svelte';
	import { Dialog } from 'bits-ui';

	interface Props {
		open: boolean;
		title: string;
		description?: string;
		children?: Snippet;
		/** The buttons, the safest first: it takes the focus. */
		actions: Snippet;
	}

	let { open = $bindable(), title, description, children, actions }: Props = $props();

	let foot = $state<HTMLElement>();

	/** The first button, also when a field of the content comes before it. */
	function focusSafest(event: Event) {
		const button = foot?.querySelector('button');
		if (!button) return;
		event.preventDefault();
		button.focus();
	}
</script>

<Dialog.Root bind:open>
	<Dialog.Portal>
		<Dialog.Overlay>
			{#snippet child({ props })}
				<div {...props} class="scrim"></div>
			{/snippet}
		</Dialog.Overlay>
		<Dialog.Content onOpenAutoFocus={focusSafest}>
			{#snippet child({ props })}
				<div {...props} class="dialog">
					<Dialog.Title>
						{#snippet child({ props })}
							<h2 {...props}>{title}</h2>
						{/snippet}
					</Dialog.Title>
					{#if description}
						<Dialog.Description>
							{#snippet child({ props })}
								<p {...props}>{description}</p>
							{/snippet}
						</Dialog.Description>
					{/if}
					{@render children?.()}
					<div class="actions" bind:this={foot}>{@render actions()}</div>
				</div>
			{/snippet}
		</Dialog.Content>
	</Dialog.Portal>
</Dialog.Root>

<style>
	.scrim {
		position: fixed;
		z-index: 20;
		inset: 0;
		background: var(--scrim);
	}
	.dialog {
		position: fixed;
		z-index: 20;
		inset: 0;
		display: grid;
		grid-template-columns: minmax(0, 1fr);
		gap: 1rem;
		width: min(28rem, 100% - 2rem);
		height: fit-content;
		max-height: calc(100% - 2rem);
		margin: auto;
		padding: 1.25rem;
		overflow-y: auto;
		border-radius: var(--radius-large);
		background: var(--bg);
		box-shadow: var(--shadow);
		overflow-wrap: anywhere;
		overscroll-behavior: contain;
	}
	.actions {
		display: flex;
		flex-wrap: wrap;
		justify-content: flex-end;
		gap: 0.5rem;
	}
	/* The whole width, side by side or, when the labels are long, one above the other. */
	@media (max-width: 599.98px) {
		.actions > :global(button) {
			flex: 1 1 auto;
		}
	}
</style>

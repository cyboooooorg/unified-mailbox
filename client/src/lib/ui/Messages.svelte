<!-- Shows what `messages.show` is given. Mounted once, in the layout. -->
<script lang="ts">
	import Undo from '@lucide/svelte/icons/undo-2';
	import { m } from '#lib/paraglide/messages.js';
	import { MESSAGE_MS, messages } from './messages.svelte';

	let hovered = $state(false);
	let focused = $state(false);

	const message = $derived(messages.current);

	// Undo must not vanish under the pointer or the focus: the time starts again after.
	$effect(() => {
		if (!message || hovered || focused) return;
		const timer = setTimeout(() => messages.hide(), MESSAGE_MS);
		return () => clearTimeout(timer);
	});

	function undo() {
		const action = message?.undo;
		messages.hide();
		action?.();
	}
</script>

<div role="status">
	{#if message}
		<!-- What is removed sends no "leave" nor "blur": the attachments stand for them. -->
		<div
			class="message"
			role="presentation"
			onpointerenter={() => (hovered = true)}
			onpointerleave={() => (hovered = false)}
			{@attach () => () => (hovered = false)}
		>
			<!-- The same text twice is said twice. -->
			{#key message.id}
				<span>{message.text}</span>
			{/key}
			{#if message.undo}
				<div
					onfocusin={() => (focused = true)}
					onfocusout={() => (focused = false)}
					{@attach () => () => (focused = false)}
				>
					<button type="button" onclick={undo}><Undo size={19} />{m.action_undo()}</button>
				</div>
			{/if}
		</div>
	{/if}
</div>

<style>
	[role='status'] {
		position: fixed;
		z-index: 28;
		right: 0;
		bottom: calc(1rem + var(--bottom-bar, 0px) + env(safe-area-inset-bottom));
		left: 0;
		display: grid;
		grid-template-columns: minmax(0, max-content);
		justify-content: center;
		padding: 0 1rem;
		pointer-events: none;
	}
	.message {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: 0 0.875rem;
		min-height: 2.75rem;
		padding: 0.25rem 0.5rem 0.25rem 1rem;
		border-radius: 0.5rem;
		background: var(--ink);
		box-shadow: var(--shadow);
		color: var(--bg);
		pointer-events: auto;
	}
	button {
		display: flex;
		align-items: center;
		gap: 0.375rem;
		min-height: var(--control);
		padding: 0 0.625rem;
		border: 0;
		border-radius: var(--radius);
		background: none;
		font-weight: 650;
		cursor: pointer;
	}
	/* --accent would not show on --ink. */
	button:focus-visible {
		outline-color: var(--bg);
		outline-offset: -2px;
	}
	span {
		min-width: 0;
		padding-right: 0.5rem;
		overflow-wrap: anywhere;
	}
	@media (max-width: 599.98px) {
		[role='status'] {
			grid-template-columns: minmax(0, 1fr);
		}
		.message {
			justify-content: space-between;
		}
	}
</style>

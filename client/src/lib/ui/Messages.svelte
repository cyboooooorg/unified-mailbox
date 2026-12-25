<!-- Shows what `messages.show` is given. Mounted once, in the layout. -->
<script lang="ts">
	import { m } from '#lib/paraglide/messages.js';
	import Button from './Button.svelte';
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
					<Button onclick={undo}>{m.action_undo()}</Button>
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
		gap: 0.25rem 1rem;
		min-height: 3.25rem;
		padding: 0.375rem 0.5rem 0.375rem 1rem;
		border: 1px solid var(--line);
		border-radius: var(--radius);
		background: var(--bg);
		box-shadow: var(--shadow);
		pointer-events: auto;
	}
	span {
		min-width: 0;
		padding-right: 0.5rem;
		overflow-wrap: anywhere;
	}
</style>

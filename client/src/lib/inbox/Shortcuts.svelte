<script lang="ts">
	import { m } from '#lib/paraglide/messages.js';
	import { Button, Dialog } from '../ui';

	let { open = $bindable() }: { open: boolean } = $props();

	const shortcuts = $derived([
		{ keys: ['j', 'k', '↓', '↑'], text: m.shortcuts_move() },
		{ keys: ['Enter', 'o'], text: m.shortcuts_open() },
		{ keys: ['x'], text: m.shortcuts_select() },
		{ keys: ['u'], text: m.shortcuts_read() },
		{ keys: ['e'], text: m.shortcuts_archive() },
		{ keys: ['#', 'Del'], text: m.shortcuts_trash() },
		{ keys: ['!'], text: m.shortcuts_junk() },
		{ keys: ['i'], text: m.shortcuts_inbox() },
		{ keys: ['v'], text: m.shortcuts_lock() },
		{ keys: ['m'], text: m.shortcuts_mute() },
		{ keys: ['d'], text: m.shortcuts_settle() },
		{ keys: ['l'], text: m.shortcuts_tag() },
		{ keys: ['/'], text: m.shortcuts_search() },
		{ keys: ['z'], text: m.shortcuts_undo() },
		{ keys: ['Esc'], text: m.shortcuts_leave() },
		{ keys: ['?'], text: m.shortcuts_help() }
	]);
</script>

<Dialog bind:open title={m.shortcuts_title()} description={m.shortcuts_scope()}>
	<dl>
		{#each shortcuts as { keys, text } (text)}
			<div>
				<dt>
					{#each keys as key (key)}<kbd>{key}</kbd>{/each}
				</dt>
				<dd>{text}</dd>
			</div>
		{/each}
	</dl>
	{#snippet actions()}
		<Button onclick={() => (open = false)}>{m.shortcuts_close()}</Button>
	{/snippet}
</Dialog>

<style>
	dl {
		display: grid;
		gap: 0.5rem;
		margin: 0;
	}
	div {
		display: flex;
		align-items: baseline;
		gap: 1rem;
	}
	dt {
		display: flex;
		flex: none;
		gap: 0.25rem;
		width: 8rem;
	}
	dd {
		margin: 0;
	}
	kbd {
		min-width: 1.625rem;
		padding: 0.125rem 0.375rem;
		border: 1px solid var(--mute);
		border-radius: 0.25rem;
		font: inherit;
		font-size: var(--small);
		text-align: center;
	}
</style>

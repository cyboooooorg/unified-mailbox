<script lang="ts">
	import { m } from '#lib/paraglide/messages.js';
	import { mode, type Mode } from '../mode/mode.svelte';
	import { Button, Dialog, ErrorMessage, messages, RadioGroup } from '../ui';
	import Section from './Section.svelte';

	const options = $derived<{ value: Mode; label: string; description: string }[]>([
		{ value: 'dry_run', label: m.mode_simulation(), description: m.mode_simulation_text() },
		{ value: 'active', label: m.mode_active(), description: m.mode_active_text() }
	]);

	/** Whether the dialog that asks before going active is open. */
	let asking = $state(false);
	/** Whether the server is being told to go active. */
	let activating = $state(false);
	let error = $state<string | null>(null);
	/** What the user just chose, until the server has stored it or they gave up. */
	let chosen = $state<Mode | null>(null);
	/** The changes, one after the other: the server ends on the last one. */
	let turn: Promise<unknown> = Promise.resolve();

	async function store(next: Mode) {
		chosen = next;
		error = null;
		activating = next === 'active';
		const change = turn.then(() => mode.choose(next));
		turn = change;
		const refused = await change;
		// The user chose again meanwhile: that choice will say how it ends.
		if (turn !== change || chosen !== next) return;
		activating = false;
		if (refused) {
			error = refused;
			// The dialog stays open, to try again.
			if (!asking) chosen = null;
			return;
		}
		chosen = null;
		asking = false;
		messages.show(next === 'active' ? m.mode_now_active() : m.mode_now_simulation());
	}

	function choose(next: Mode) {
		if (next === 'dry_run') return void store(next);
		error = null;
		chosen = next;
		asking = true;
	}

	/** Cancel, Escape or a press outside: whatever was sent, it means simulation. */
	function giveUp() {
		asking = false;
		if (activating) return void store('dry_run');
		chosen = null;
		error = null;
	}
</script>

<!-- The simulation badge leads here. -->
<div id="sorting">
	<Section title={m.mode_title()}>
		{#if mode.failed}
			<ErrorMessage alert={false}>{m.mode_unread()}</ErrorMessage>
		{:else if !mode.current}
			<p>{m.status_loading()}</p>
		{/if}
		<!-- Choosing one also mends a stored mode that the server cannot read. -->
		{#if mode.current || mode.failed}
			<RadioGroup
				label={m.mode_label()}
				value={chosen ?? mode.current}
				{options}
				onchange={(next: Mode) => choose(next)}
			/>
		{/if}
		{#if error && !asking}
			<ErrorMessage>{error}</ErrorMessage>
		{/if}
	</Section>
</div>

<Dialog
	bind:open={
		() => asking,
		(open: boolean) => {
			if (open) asking = true;
			else giveUp();
		}
	}
	title={m.mode_confirm_title()}
	description={m.mode_confirm_text()}
>
	<ul>
		<li>{m.mode_confirm_tags()}</li>
		<li>{m.mode_confirm_spam()}</li>
		<li>{m.mode_confirm_archive()}</li>
		<li>{m.mode_confirm_rescue()}</li>
	</ul>
	<p>{m.mode_confirm_before()}</p>
	<p>{m.mode_confirm_safe()}</p>
	{#if error}
		<ErrorMessage>{error}</ErrorMessage>
	{/if}
	{#snippet actions()}
		<Button onclick={giveUp}>{m.action_cancel()}</Button>
		<Button variant="primary" disabled={activating} onclick={() => store('active')}>
			{m.mode_confirm()}
		</Button>
	{/snippet}
</Dialog>

<style>
	ul {
		display: grid;
		gap: 0.25rem;
		margin: 0;
		padding-left: 1.25rem;
	}
</style>

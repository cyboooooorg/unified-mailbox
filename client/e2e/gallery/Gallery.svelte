<!-- Every component of lib/ui, with invented data. -->
<script lang="ts">
	import Archive from '@lucide/svelte/icons/archive';
	import Ellipsis from '@lucide/svelte/icons/ellipsis';
	import Lock from '@lucide/svelte/icons/lock';
	import LockOpen from '@lucide/svelte/icons/lock-open';
	import SlidersHorizontal from '@lucide/svelte/icons/sliders-horizontal';
	import { theme, type Mode, type Palette } from '../../src/lib/theme/theme.svelte';
	import {
		Button,
		Checkbox,
		Chip,
		ColorChoice,
		Dialog,
		ErrorMessage,
		IconButton,
		Menu,
		Messages,
		messages,
		Panel,
		RadioGroup,
		SearchField,
		Select,
		Tag,
		TextArea,
		TextField
	} from '../../src/lib/ui';

	let locked = $state(false);
	let dialogOpen = $state(false);
	let name = $state('Office computer');
	let unread = $state(true);
	let period = $state('week');
	let line = $state('before:yesterday');
	let note = $state('Receipts and orders.');
	let color = $state('#2f9e44');
</script>

<main>
	<h1>Components</h1>

	<section>
		<h2>Theme</h2>
		<RadioGroup
			label="Mode"
			value={theme.appearance.mode}
			options={[
				{ value: 'device', label: 'Device' },
				{ value: 'light', label: 'Light' },
				{ value: 'dark', label: 'Dark' }
			]}
			onchange={(mode: Mode) => theme.set({ mode })}
		/>
		<RadioGroup
			label="Palette"
			value={theme.appearance.palette}
			options={[
				{ value: 'highlighter', label: 'Highlighter' },
				{ value: 'ledger', label: 'Ledger' },
				{ value: 'indigo', label: 'Indigo' }
			]}
			onchange={(palette: Palette) => theme.set({ palette })}
		/>
		<RadioGroup
			label="Explained"
			value={period}
			options={[
				{ value: 'week', label: 'Week', description: 'The last seven days, today included.' },
				{ value: 'month', label: 'Month', description: 'The last thirty days.' }
			]}
			onchange={(next: string) => {
				period = next;
			}}
		/>
	</section>

	<section>
		<h2>Buttons</h2>
		<div class="row">
			<Button variant="primary" onclick={() => messages.show('Saved.')}>Save</Button>
			<Button onclick={() => (dialogOpen = true)}>Remove</Button>
			<Button disabled>Disabled</Button>
		</div>
		<div class="row">
			<IconButton
				label="Archive"
				icon={Archive}
				onclick={() => messages.show('Archived.', { undo: () => messages.show('Back.') })}
			/>
			<IconButton
				label="Lock"
				icon={locked ? Lock : LockOpen}
				pressed={locked}
				onclick={() => (locked = !locked)}
			/>
			<Panel label="Filters" icon={SlidersHorizontal}>
				<Checkbox label="Unread" bind:checked={unread} />
			</Panel>
			<Menu
				label="More actions"
				icon={Ellipsis}
				items={[
					{ label: 'Move to inbox', onselect: () => messages.show('Moved.') },
					{ label: 'Mute the conversation', disabled: true, onselect: () => {} },
					{ label: 'Remove the account…', onselect: () => (dialogOpen = true) }
				]}
			/>
		</div>
	</section>

	<section>
		<h2>Fields</h2>
		<TextField label="Device name" bind:value={name} />
		<TextArea label="Description" bind:value={note} />
		<ColorChoice
			label="Colour"
			bind:value={color}
			colors={[
				{ value: '#2f9e44', label: 'Green' },
				{ value: '#1971c2', label: 'Blue' }
			]}
			otherLabel="Other"
			pickLabel="Choose the colour"
		/>
		<SearchField
			label="Search"
			placeholder="Search (from:, tag:)"
			bind:value={line}
			error="“yesterday” is not a day."
			onsubmit={() => {}}
			helpLabel="Search help"
		>
			{#snippet help()}<p>from:agency</p>{/snippet}
		</SearchField>
		<Select
			label="Period"
			value={period}
			options={[
				{ value: 'day', label: 'Day' },
				{ value: 'week', label: 'Week' },
				{ value: 'month', label: 'Month' }
			]}
			onchange={(value: string) => {
				period = value;
			}}
		/>
		<Checkbox label="Unread" bind:checked={unread} />
		<Checkbox label="Work" color="#2f6fd0" checked={false} />
		<Checkbox label="Select a mail" hideLabel checked={false} />
		<Chip label="Unread" removeLabel="Remove the filter Unread" onremove={() => {}} />
		<Chip label="Inbox" removeLabel="Remove the filter Inbox" quiet onremove={() => {}} />
		<Chip label="Everywhere" />
	</section>

	<section>
		<h2>Tags and errors</h2>
		<div class="row">
			<Tag name="Travel" color="#e0522d" />
			<Tag name="Work" color="#2d7de0" />
		</div>
		<ErrorMessage alert={false}>This code is invalid or expired.</ErrorMessage>
	</section>
</main>

<Dialog bind:open={dialogOpen} title="Remove the account?" description="Its mail stays there.">
	{#snippet actions()}
		<Button onclick={() => (dialogOpen = false)}>Cancel</Button>
		<Button variant="primary" onclick={() => (dialogOpen = false)}>Confirm</Button>
	{/snippet}
</Dialog>
<Messages />

<style>
	main {
		display: grid;
		gap: 2rem;
		max-width: 40rem;
		margin: 0 auto;
		padding: 1.5rem 1rem 6rem;
	}
	section {
		display: grid;
		gap: 1rem;
	}
	.row {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: 0.5rem;
	}
</style>

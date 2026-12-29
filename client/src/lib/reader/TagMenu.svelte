<!-- The tag of the open mail: a button that opens the list of the others. -->
<script lang="ts">
	import ChevronDown from '@lucide/svelte/icons/chevron-down';
	import { m } from '#lib/paraglide/messages.js';
	import type { components } from '../api/schema';
	import { tagName } from '../inbox/names';
	import { Menu, Tag } from '../ui';

	interface Props {
		/** The key of its tag. */
		tag: string | null;
		/** What stands for it: its name, or that it has none. */
		name: string;
		tags: components['schemas']['TagDto'][];
		open: boolean;
		onselect: (tag: string) => void;
	}

	let { tag, name, tags, open = $bindable(), onselect }: Props = $props();

	const color = $derived(tags.find((one) => one.key === tag)?.color);

	let place = $state<HTMLElement>();
	// Opened by its key from far down the mail, the list would show beside nothing.
	$effect(() => {
		if (open) place?.scrollIntoView({ block: 'nearest' });
	});
</script>

<span class="place" bind:this={place}>
	<Menu
		label={m.correct_change_from({ tag: name })}
		bind:open
		items={tags.map((one) => ({
			label: tagName(one.key, tags),
			color: one.color,
			checked: one.key === tag,
			onselect: () => onselect(one.key)
		}))}
	>
		<span class="tag">
			{#if tag}<Tag {name} color={color ?? 'var(--mute)'} />{:else}{name}{/if}
			<ChevronDown size={15} aria-hidden="true" />
		</span>
	</Menu>
</span>

<style>
	.place {
		display: inline-flex;
		max-width: 100%;
		/* Under the bar of the mail, which stays in sight. */
		scroll-margin-block: 5rem;
	}
	.tag {
		display: flex;
		align-items: center;
		gap: 0.375rem;
		overflow-wrap: anywhere;
		text-align: start;
	}
	.tag :global(span) {
		color: inherit;
	}
	.tag > :global(svg) {
		flex: none;
	}
</style>

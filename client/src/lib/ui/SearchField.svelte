<!-- A field to search with: its help inside it, its error under it. -->
<script lang="ts">
	import type { Snippet } from 'svelte';
	import CircleQuestionMark from '@lucide/svelte/icons/circle-question-mark';
	import Search from '@lucide/svelte/icons/search';
	import ErrorMessage from './ErrorMessage.svelte';
	import Panel from './Panel.svelte';

	interface Props {
		/** The accessible name: the placeholder goes with the first letter. */
		label: string;
		placeholder: string;
		value: string;
		/** What is wrong with the line, until it changes. */
		error?: string | null;
		/** Enter. */
		onsubmit: () => void;
		/** The user changes the line. */
		oninput?: () => void;
		/** Escape, once the field is empty. */
		onleave?: () => void;
		/** Names the button of the help, and its panel. */
		helpLabel: string;
		help: Snippet;
	}

	let {
		label,
		placeholder,
		value = $bindable(),
		error = null,
		onsubmit,
		oninput,
		onleave,
		helpLabel,
		help
	}: Props = $props();

	const id = $props.id();
	let input: HTMLInputElement;
	export function focus(): void {
		input.focus();
	}
	export function blur(): void {
		input.blur();
	}

	function onkeydown(event: KeyboardEvent) {
		// While a word is being composed, the keys are for its candidates.
		if (event.key !== 'Escape' || event.isComposing) return;
		event.preventDefault();
		if (value === '') onleave?.();
		else {
			value = '';
			oninput?.();
		}
	}
</script>

<form
	role="search"
	onsubmit={(event) => {
		event.preventDefault();
		onsubmit();
	}}
>
	<div class="field">
		<Search size={19} aria-hidden="true" />
		<input
			bind:this={input}
			bind:value
			type="text"
			role="searchbox"
			aria-label={label}
			aria-invalid={error ? 'true' : undefined}
			aria-describedby={error ? `${id}-error` : undefined}
			{placeholder}
			autocomplete="off"
			autocapitalize="none"
			spellcheck="false"
			enterkeyhint="search"
			oninput={() => oninput?.()}
			{onkeydown}
		/>
		<Panel label={helpLabel} icon={CircleQuestionMark}>{@render help()}</Panel>
	</div>
	{#if error}
		<div class="error" id="{id}-error"><ErrorMessage>{error}</ErrorMessage></div>
	{/if}
</form>

<style>
	.field {
		display: flex;
		align-items: center;
		border: 1px solid var(--mute);
		border-radius: var(--radius);
		background: var(--bg);
	}
	.field > :global(svg) {
		flex: none;
		margin-left: 0.625rem;
		color: var(--mute);
	}
	/* The ring goes around the whole field, not around the text alone. */
	.field:has(input:focus-visible) {
		outline: 2px solid var(--accent);
		outline-offset: 2px;
	}
	/* As tall as the other controls, border included, and as large to the touch. */
	.field :global(button) {
		margin-block: -1px;
	}
	input {
		flex: 1;
		min-width: 0;
		height: calc(var(--control) - 2px);
		padding: 0 0.5rem;
		border: 0;
		outline: none;
		background: none;
		font-size: var(--field);
		text-overflow: ellipsis;
	}
	input::placeholder {
		color: var(--mute);
		opacity: 1;
	}
	.error {
		margin-top: 0.5rem;
	}
</style>

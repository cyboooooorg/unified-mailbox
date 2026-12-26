<script lang="ts" generics="T extends string">
	import type { Snippet } from 'svelte';

	interface Props {
		label: string;
		value: T;
		options: { value: T; label: string }[];
		onchange: (value: T) => void;
		/** Drawn above the label of an option. */
		preview?: Snippet<[T]>;
	}

	let { label, value, options, onchange, preview }: Props = $props();

	const name = $props.id();
</script>

<fieldset>
	<legend>{label}</legend>
	<div>
		{#each options as option (option.value)}
			<label>
				<input
					type="radio"
					{name}
					value={option.value}
					checked={option.value === value}
					onchange={() => onchange(option.value)}
				/>
				{@render preview?.(option.value)}
				{option.label}
			</label>
		{/each}
	</div>
</fieldset>

<style>
	fieldset {
		min-width: 0;
		margin: 0;
		padding: 0;
		border: 0;
	}
	legend {
		margin-bottom: 0.5rem;
		padding: 0;
		font-weight: 600;
	}
	div {
		/* Equal columns; fewer of them when the text is large. */
		display: grid;
		grid-template-columns: repeat(auto-fit, minmax(min(100%, 6.25rem), 1fr));
		gap: 0.5rem;
	}
	label {
		position: relative;
		display: flex;
		flex-direction: column;
		justify-content: center;
		gap: 0.5rem;
		min-height: max(var(--control), 2.625rem);
		padding: 0.5625rem 0.5rem;
		text-align: center;
		border: 1px solid var(--line);
		border-radius: var(--radius);
		cursor: pointer;
	}
	/* Over the whole option, unseen: a screen reader's own cursor finds it there. */
	input {
		position: absolute;
		inset: 0;
		width: 100%;
		height: 100%;
		margin: 0;
		opacity: 0;
		cursor: pointer;
	}
	label:has(:checked) {
		border-color: var(--accent);
		box-shadow: inset 0 0 0 1px var(--accent);
		font-weight: 650;
	}
	label:has(:focus-visible) {
		outline: 2px solid var(--accent);
		outline-offset: 2px;
	}
	@media (hover: hover) {
		label:hover:not(:has(:checked)) {
			background: var(--sel);
		}
	}
	/* Forced colours drop the shadow, which makes the chosen frame thicker. */
	@media (forced-colors: active) {
		label:has(:checked) {
			border: 3px solid Highlight;
		}
	}
</style>

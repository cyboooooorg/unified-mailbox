<script lang="ts" generics="T extends string">
	interface Props {
		label: string;
		value: T;
		options: { value: T; label: string }[];
		onchange: (value: T) => void;
	}

	let { label, value, options, onchange }: Props = $props();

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
		margin-bottom: 0.375rem;
		padding: 0;
		font-weight: 600;
	}
	div {
		display: flex;
		flex-wrap: wrap;
		gap: 0.375rem;
	}
	label {
		position: relative;
		display: flex;
		align-items: center;
		min-height: var(--control);
		padding: 0.375rem 0.875rem;
		border: 1px solid var(--mute);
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
		background: var(--accent);
		color: var(--on-accent);
		font-weight: 600;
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
	/* Forced colours drop the background, the only sign of the choice. */
	@media (forced-colors: active) {
		label:has(:checked) {
			border: 3px solid Highlight;
		}
	}
</style>

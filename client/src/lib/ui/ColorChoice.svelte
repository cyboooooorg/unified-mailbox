<script lang="ts">
	import { flushSync } from 'svelte';

	interface Props {
		label: string;
		/** `#rrggbb`. */
		value: string;
		/** Those offered, each with the name a screen reader says. */
		colors: { value: string; label: string }[];
		/** The choice of any other colour, and the label of the field that takes it. */
		otherLabel: string;
		pickLabel: string;
	}

	let { label, value = $bindable(), colors, otherLabel, pickLabel }: Props = $props();

	const name = $props.id();

	const offered = (color: string) => colors.find((one) => one.value === color.toLowerCase());
	// Kept apart from the value: the picker may give one of the colours offered.
	let other = $state(!offered(value));
	let picker = $state<HTMLInputElement>();

	function choose(color: string) {
		other = false;
		value = color;
	}

	/** A press on "Other" opens the browser's picker; the arrows only pass over it. */
	function open(event: MouseEvent) {
		if (event.detail === 0) return;
		flushSync(() => (other = true));
		try {
			picker?.showPicker();
		} catch {
			// The field is there to be pressed.
		}
	}
</script>

<fieldset>
	<legend>{label}</legend>
	<div>
		{#each colors as color (color.value)}
			<label class="one" title={color.label}>
				<input
					type="radio"
					{name}
					aria-label={color.label}
					checked={!other && offered(value) === color}
					onchange={() => choose(color.value)}
				/>
				<span class="dot" style:--dot={color.value} aria-hidden="true"></span>
			</label>
		{/each}
		<label class="other">
			<input type="radio" {name} checked={other} onchange={() => (other = true)} onclick={open} />
			{otherLabel}
		</label>
		{#if other}
			<input class="picker" type="color" aria-label={pickLabel} bind:this={picker} bind:value />
		{/if}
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
		display: flex;
		flex-wrap: wrap;
		gap: 0.375rem;
	}
	label {
		position: relative;
		display: grid;
		place-items: center;
		min-width: 2.75rem;
		min-height: 2.75rem;
		border: 1px solid transparent;
		border-radius: var(--radius);
		cursor: pointer;
	}
	.other {
		padding: 0 0.75rem;
		border-color: var(--mute);
	}
	/* Over the whole option, unseen: a screen reader's own cursor finds it there. */
	[type='radio'] {
		position: absolute;
		/* The border of the label too. */
		inset: -1px;
		width: calc(100% + 2px);
		height: calc(100% + 2px);
		margin: 0;
		opacity: 0;
		cursor: pointer;
	}
	.dot {
		width: 1.5rem;
		height: 1.5rem;
		border: 1px solid var(--mute);
		border-radius: 50%;
		background: var(--dot);
		/* The colour is the choice itself. */
		forced-color-adjust: none;
		pointer-events: none;
	}
	label:has(:checked) {
		border-color: var(--accent);
		box-shadow: inset 0 0 0 1px var(--accent);
		font-weight: 600;
	}
	label:has(:focus-visible) {
		outline: 2px solid var(--accent);
		outline-offset: 2px;
	}
	.picker {
		width: 3.5rem;
		height: 2.75rem;
		padding: 0.25rem;
		border: 1px solid var(--mute);
		border-radius: var(--radius);
		background: var(--bg);
		cursor: pointer;
	}
	/* Forced colours drop the shadow, which makes the chosen frame thicker. */
	@media (forced-colors: active) {
		label:has(:checked) {
			border: 3px solid Highlight;
		}
	}
</style>

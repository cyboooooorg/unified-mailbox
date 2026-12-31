<script lang="ts">
	import type { HTMLInputAttributes } from 'svelte/elements';

	interface Props extends Omit<HTMLInputAttributes, 'value' | 'class' | 'style'> {
		label: string;
		/** For a field whose placeholder says what it takes: the label is only read. */
		hideLabel?: boolean;
		value: string;
	}

	let { label, hideLabel = false, value = $bindable(), ...input }: Props = $props();
</script>

<label>
	<span class:hidden={hideLabel}>{label}</span>
	<input {...input} bind:value />
</label>

<style>
	label {
		display: grid;
		gap: 0.375rem;
		font-weight: 600;
	}
	.hidden {
		position: absolute;
		overflow: hidden;
		width: 1px;
		height: 1px;
		clip-path: inset(50%);
		white-space: nowrap;
	}
	input {
		width: 100%;
		min-height: var(--control);
		padding: 0.375rem 0.75rem;
		border: 1px solid var(--mute);
		border-radius: var(--radius);
		background: var(--bg);
		font-size: var(--field);
		font-weight: 400;
	}
</style>

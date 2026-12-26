<script lang="ts">
	import type { HTMLInputAttributes } from 'svelte/elements';

	interface Props extends Omit<HTMLInputAttributes, 'value' | 'class' | 'style'> {
		label: string;
		value: string;
	}

	let { label, value = $bindable(), ...input }: Props = $props();
</script>

<label>
	{label}
	<input {...input} bind:value />
</label>

<style>
	label {
		display: grid;
		gap: 0.375rem;
		font-weight: 600;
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

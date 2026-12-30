<script lang="ts">
	import type { HTMLTextareaAttributes } from 'svelte/elements';

	interface Props extends Omit<HTMLTextareaAttributes, 'value' | 'class' | 'style'> {
		label: string;
		value: string;
	}

	let { label, value = $bindable(), rows = 5, ...field }: Props = $props();
</script>

<label>
	{label}
	<textarea {...field} {rows} bind:value></textarea>
</label>

<style>
	label {
		display: grid;
		gap: 0.375rem;
		font-weight: 600;
	}
	textarea {
		width: 100%;
		padding: 0.5rem 0.75rem;
		border: 1px solid var(--mute);
		border-radius: var(--radius);
		background: var(--bg);
		font-size: var(--field);
		font-weight: 400;
		resize: vertical;
	}
</style>

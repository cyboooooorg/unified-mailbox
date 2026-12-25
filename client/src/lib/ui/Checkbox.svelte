<script lang="ts">
	interface Props {
		label: string;
		checked: boolean;
		disabled?: boolean;
	}

	let { label, checked = $bindable(), disabled = false }: Props = $props();
</script>

<label class:disabled>
	<input type="checkbox" bind:checked {disabled} />
	{label}
</label>

<style>
	label {
		display: inline-flex;
		align-items: center;
		gap: 0.625rem;
		min-height: var(--control);
		cursor: pointer;
	}
	.disabled {
		opacity: 0.5;
		cursor: default;
	}
	input {
		display: grid;
		place-content: center;
		flex: none;
		width: 1.25rem;
		height: 1.25rem;
		margin: 0;
		border: 1px solid var(--mute);
		border-radius: 0.25rem;
		appearance: none;
		background: var(--bg);
		cursor: inherit;
	}
	input:checked {
		border-color: var(--accent);
		background: var(--accent);
	}
	input:checked::before {
		width: 0.375rem;
		height: 0.6875rem;
		border: solid var(--on-accent);
		border-width: 0 2px 2px 0;
		content: '';
		transform: translateY(-1px) rotate(45deg);
	}
	/* Forced colours drop the background: the browser draws its own box. */
	@media (forced-colors: active) {
		input {
			appearance: auto;
		}
		input:checked::before {
			content: none;
		}
	}
</style>

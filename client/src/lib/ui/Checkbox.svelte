<script lang="ts">
	interface Props {
		label: string;
		checked: boolean;
		disabled?: boolean;
		/** For a box whose row already says what it is: the label is only read. */
		hideLabel?: boolean;
		/** The colour of a dot before the label, as `Tag` has. */
		color?: string;
		tabindex?: number;
		onchange?: (checked: boolean) => void;
	}

	let {
		label,
		checked = $bindable(),
		disabled = false,
		hideLabel = false,
		color,
		tabindex,
		onchange
	}: Props = $props();
</script>

<label class:disabled>
	<input
		type="checkbox"
		bind:checked
		{disabled}
		{tabindex}
		onchange={(event) => onchange?.(event.currentTarget.checked)}
	/>
	{#if color}<span class="dot" style:--tag={color}></span>{/if}
	<span class:hidden={hideLabel}>{label}</span>
</label>

<style>
	label {
		display: inline-flex;
		align-items: center;
		gap: 0.625rem;
		min-height: var(--control);
		cursor: pointer;
	}
	span {
		min-width: 0;
		overflow-wrap: anywhere;
	}
	.dot {
		flex: none;
		width: 0.5rem;
		height: 0.5rem;
		border-radius: 50%;
		background: var(--tag);
	}
	.hidden {
		position: absolute;
		width: 1px;
		height: 1px;
		overflow: hidden;
		clip-path: inset(50%);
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

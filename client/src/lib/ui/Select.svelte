<script lang="ts" generics="T extends string">
	import ChevronDown from '@lucide/svelte/icons/chevron-down';

	interface Props {
		label: string;
		/** For a select whose title already says what it is: the label is only read. */
		hideLabel?: boolean;
		value: T;
		options: { value: T; label: string }[];
		/** Until it settles, the choice shows; then `value` does, changed or not. */
		onchange: (value: T) => void | Promise<void>;
	}

	let { label, hideLabel = false, value, options, onchange }: Props = $props();

	const id = $props.id();

	async function change(event: Event & { currentTarget: HTMLSelectElement }) {
		const select = event.currentTarget;
		await onchange(options[select.selectedIndex].value);
		select.value = value;
	}
</script>

<div>
	<label for={id} class:hidden={hideLabel}>{label}</label>
	<span>
		<select {id} {value} onchange={change}>
			{#each options as option (option.value)}
				<option value={option.value}>{option.label}</option>
			{/each}
		</select>
		<ChevronDown size={19} aria-hidden="true" />
	</span>
</div>

<style>
	div {
		display: grid;
		gap: 0.375rem;
	}
	label {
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
	span {
		display: grid;
		align-items: center;
	}
	span > :global(*) {
		grid-area: 1 / 1;
	}
	span > :global(svg) {
		justify-self: end;
		margin-right: 0.625rem;
		pointer-events: none;
	}
	select {
		width: 100%;
		min-height: var(--control);
		padding: 0.375rem 2.25rem 0.375rem 0.75rem;
		border: 1px solid var(--mute);
		border-radius: var(--radius);
		appearance: none;
		background: var(--bg);
		font-size: var(--field);
		text-overflow: ellipsis;
	}
	/* The list some browsers draw takes its colours from here. */
	option {
		background: var(--bg);
		color: var(--ink);
	}
</style>

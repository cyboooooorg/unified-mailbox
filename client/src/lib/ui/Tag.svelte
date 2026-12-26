<script lang="ts">
	interface Props {
		name: string;
		/** Chosen by the user, so it may not be readable: it only fills the dot. */
		color: string;
	}

	let { name, color }: Props = $props();
</script>

<span style:--tag={color}>{name}</span>

<style>
	span {
		display: inline-flex;
		align-items: center;
		gap: 0.375rem;
		color: var(--mute);
		font-size: var(--small);
	}
	span::before {
		flex: none;
		width: 0.5rem;
		height: 0.5rem;
		border-radius: 50%;
		background: var(--tag);
		content: '';
	}
</style>

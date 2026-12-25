<script lang="ts">
	import { m } from '#lib/paraglide/messages.js';
	import type { components } from '../api/schema';
	import type { Loaded } from '../status/sync';
	import { ErrorMessage } from '../ui';
	import Section from './Section.svelte';

	interface Props {
		devices: Loaded<components['schemas']['DeviceDto'][]>;
	}

	let { devices }: Props = $props();
</script>

<Section title={m.status_devices_heading()}>
	{#if devices.failed}
		<ErrorMessage alert={false}>{m.status_unreachable()}</ErrorMessage>
	{:else if devices.data}
		<ul>
			{#each devices.data as device (device.id)}
				<li>
					<span>{device.name}</span>
					{#if device.current}<strong>{m.status_device_current()}</strong>{/if}
				</li>
			{/each}
		</ul>
	{:else}
		<p>{m.status_loading()}</p>
	{/if}
</Section>

<style>
	ul {
		margin: 0;
		padding: 0;
		list-style: none;
	}
	li {
		display: flex;
		flex-wrap: wrap;
		align-items: baseline;
		justify-content: space-between;
		gap: 0 1rem;
		padding: var(--row-y) 0;
		overflow-wrap: anywhere;
	}
	li + li {
		border-top: 1px solid var(--line);
	}
	li:first-child {
		padding-top: 0;
	}
	li:last-child {
		padding-bottom: 0;
	}
	span {
		font-weight: 600;
	}
	strong {
		color: var(--mute);
		font-weight: 400;
	}
</style>

<script lang="ts">
	import { m } from '#lib/paraglide/messages.js';
	import { api } from '../api/app';
	import { describeError, genericError } from '../api/errors';
	import type { components } from '../api/schema';
	import { session } from '../auth/session.svelte';
	import { isolated, withoutBidi } from '../i18n/bidi';
	import { formatRelative } from '../i18n/format';
	import { locale } from '../i18n/locale.svelte';
	import type { Loaded } from '../status/sync';
	import { Button, Dialog, ErrorMessage, messages } from '../ui';
	import PairDeviceDialog from './PairDeviceDialog.svelte';
	import Section from './Section.svelte';

	type Device = components['schemas']['DeviceDto'];

	interface Props {
		devices: Loaded<Device[]>;
		/** The list is to be loaded again: a device lost its access, or times have passed. */
		onreload: () => void;
	}

	let { devices, onreload }: Props = $props();

	// The current one first; a sort keeps the order of the server among the others.
	const listed = $derived(
		[...(devices.data ?? [])].sort((a, b) => Number(b.current) - Number(a.current))
	);

	// No event says that a device was seen again: the list is asked for each minute.
	function reloadIfVisible() {
		if (document.visibilityState === 'visible') onreload();
	}

	// "3 minutes ago" ages, and starts again when the devices are loaded.
	let tick = $state(0);
	$effect(() => {
		const timer = setInterval(() => {
			tick++;
			reloadIfVisible();
		}, 60_000);
		return () => clearInterval(timer);
	});
	const now = $derived.by(() => {
		void tick;
		void devices;
		return new Date();
	});

	const seen = (device: Device) =>
		device.last_seen_at === null
			? m.devices_never_seen()
			: m.devices_seen({ time: formatRelative(device.last_seen_at, now, locale.current) });

	let pairing = $state(false);

	let revoking = $state(false);
	let asked = $state<Device | null>(null);
	/** Which opening of the dialog is on screen: a failure belongs to the one that asked. */
	let opening = 0;
	let busy = $state(false);
	let revokeError = $state<string | null>(null);
	/** What failed once its dialog was closed. */
	let error = $state<string | null>(null);

	const description = $derived(
		[
			asked?.current ? m.devices_revoke_current_text() : m.devices_revoke_text(),
			...(asked?.current && devices.data?.length === 1 ? [m.devices_revoke_last()] : [])
		].join(' ')
	);

	function ask(device: Device) {
		opening++;
		asked = device;
		revokeError = null;
		error = null;
		revoking = true;
	}

	async function revoke() {
		if (!asked || busy) return;
		const device = asked;
		const mine = opening;
		/** In its dialog, or under the list when it was closed meanwhile. */
		const fail = (text: string) => {
			if (revoking && opening === mine) revokeError = text;
			else error = text;
		};
		busy = true;
		revokeError = null;
		try {
			const { error: body, response } = await api.DELETE('/api/v1/devices/{id}', {
				params: { path: { id: device.id } }
			});
			// 404: another device already did it.
			if (response.ok || response.status === 404) {
				if (asked?.id === device.id) revoking = false;
				messages.show(m.devices_revoked({ name: isolated(device.name) }));
				// Its token is dead: no need to wait for the stream to say so.
				if (device.current) session.signOut();
				else onreload();
			} else {
				fail(describeError(body));
			}
		} catch {
			fail(genericError());
		} finally {
			busy = false;
		}
	}
</script>

<svelte:document onvisibilitychange={reloadIfVisible} />

<Section title={m.status_devices_heading()}>
	{#if devices.failed}
		<ErrorMessage alert={false}>{m.status_unreachable()}</ErrorMessage>
	{:else if !devices.data}
		<p>{m.status_loading()}</p>
	{/if}
	{#if devices.data}
		<ul>
			{#each listed as device (device.id)}
				<li>
					<div class="text">
						<strong><bdi>{withoutBidi(device.name)}</bdi></strong>
						<span>{device.current ? m.status_device_current() : seen(device)}</span>
					</div>
					<Button
						aria-label={m.devices_revoke_label({ name: isolated(device.name) })}
						onclick={() => ask(device)}
					>
						{m.devices_revoke()}
					</Button>
				</li>
			{/each}
		</ul>
		{#if error}
			<ErrorMessage>{error}</ErrorMessage>
		{/if}
		<div class="pair">
			<Button onclick={() => (pairing = true)}>{m.devices_pair()}</Button>
		</div>
	{/if}
</Section>

{#if pairing && devices.data}
	<PairDeviceDialog devices={devices.data} onclose={() => (pairing = false)} />
{/if}

<Dialog
	bind:open={revoking}
	title={m.devices_revoke_title({ name: isolated(asked?.name) })}
	{description}
>
	{#if revokeError}
		<ErrorMessage>{revokeError}</ErrorMessage>
	{/if}
	{#snippet actions()}
		<Button onclick={() => (revoking = false)}>{m.action_cancel()}</Button>
		<Button variant="primary" disabled={busy} onclick={revoke}>{m.devices_revoke()}</Button>
	{/snippet}
</Dialog>

<style>
	ul {
		margin: 0;
		padding: 0;
		list-style: none;
	}
	li {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		justify-content: space-between;
		gap: 0.5rem 1rem;
		padding: var(--row-y) 0;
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
	.text {
		display: grid;
		min-width: 0;
		overflow-wrap: anywhere;
	}
	.text span {
		color: var(--mute);
	}
	.pair {
		display: grid;
		justify-items: start;
	}
	/* A thumb reaches it anywhere. */
	@media (max-width: 599.98px) {
		.pair {
			justify-items: stretch;
		}
	}
</style>

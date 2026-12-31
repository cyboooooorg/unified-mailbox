<!--
	Shows a new pairing code. Mounted for one opening only: the code lives here and is
	forgotten with the component, so an answer that comes after reaches nothing.
-->
<script lang="ts">
	import { onMount, untrack } from 'svelte';
	import { m } from '#lib/paraglide/messages.js';
	import { api } from '../api/app';
	import { describeError, genericError } from '../api/errors';
	import type { components } from '../api/schema';
	import { isolated } from '../i18n/bidi';
	import { formatTime } from '../i18n/format';
	import { locale } from '../i18n/locale.svelte';
	import { Button, Dialog, ErrorMessage, messages } from '../ui';

	interface Props {
		/** As loaded now: one that was not there at the opening has just been paired. */
		devices: components['schemas']['DeviceDto'][];
		onclose: () => void;
	}

	let { devices, onclose }: Props = $props();

	const known = new Set(untrack(() => devices).map((device) => device.id));

	/** A secret: never stored, logged or put in an address. */
	let shown = $state.raw<{ code: string; expiresAt: number } | null>(null);
	let expired = $state(false);
	let error = $state<string | null>(null);
	let busy = $state(false);
	// Stays while the next request runs, so that the button does not go and come back.
	let failed = $state(false);

	async function ask() {
		if (busy) return;
		busy = true;
		error = null;
		try {
			const { data, error: body, response } = await api.POST('/api/v1/devices/pairing-codes');
			if (data) {
				// This clock may be far from the server's: the server says for how long the code
				// works, this one until when.
				const now = Date.now();
				const sent = Date.parse(response.headers.get('date') ?? '');
				const lifetime = Date.parse(data.expires_at) - (Number.isNaN(sent) ? now : sent);
				expired = false;
				failed = false;
				shown = { code: data.code, expiresAt: now + lifetime };
			} else {
				error = describeError(body);
				failed = true;
			}
		} catch {
			error = genericError();
			failed = true;
		} finally {
			busy = false;
		}
	}

	onMount(() => void ask());

	/** Timers sleep in a hidden tab: the clock is also read when the page shows again. */
	function expireIfDue() {
		if (!shown || Date.now() < shown.expiresAt) return;
		shown = null;
		expired = true;
	}

	$effect(() => {
		if (!shown) return;
		const { expiresAt } = shown;
		let timer: ReturnType<typeof setTimeout>;
		// A timer may fire before the clock is there: it is then armed again.
		const arm = () => {
			timer = setTimeout(
				() => (Date.now() < expiresAt ? arm() : expireIfDue()),
				expiresAt - Date.now()
			);
		};
		arm();
		return () => clearTimeout(timer);
	});

	$effect(() => {
		const paired = devices.find((device) => !known.has(device.id));
		if (!paired) return;
		untrack(() => {
			messages.show(m.devices_paired({ name: isolated(paired.name) }));
			onclose();
		});
	});
</script>

<svelte:document onvisibilitychange={expireIfDue} />

<Dialog
	bind:open={
		() => true,
		(open) => {
			if (!open) onclose();
		}
	}
	title={m.devices_pair()}
>
	<!-- Read aloud when it comes: the focus is on Close by then. -->
	<div class="answer" aria-live="polite">
		{#if shown}
			<p>{m.devices_pair_instructions({ address: location.origin })}</p>
			<p class="code">{shown.code}</p>
			<p>
				{m.devices_pair_until({ time: formatTime(new Date(shown.expiresAt), locale.current) })}
			</p>
		{:else if busy}
			<p>{m.status_loading()}</p>
		{:else if expired}
			<p>{m.devices_pair_expired()}</p>
		{/if}
	</div>
	{#if error}
		<ErrorMessage>{error}</ErrorMessage>
	{/if}
	{#snippet actions()}
		<Button onclick={onclose}>{m.devices_close()}</Button>
		{#if expired || failed}
			<Button variant="primary" disabled={busy} onclick={ask}>{m.devices_pair_new()}</Button>
		{/if}
	{/snippet}
</Dialog>

<style>
	.answer {
		display: grid;
		gap: 1rem;
	}
	.code {
		font-family: ui-monospace, monospace;
		font-size: 1.75rem;
		font-weight: 700;
		text-align: center;
		user-select: all;
	}
</style>

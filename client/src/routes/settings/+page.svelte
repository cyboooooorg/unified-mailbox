<script lang="ts">
	import { m } from '#lib/paraglide/messages.js';
	import { api } from '../../lib/api/app';
	import type { components } from '../../lib/api/schema';
	import { session } from '../../lib/auth/session.svelte';
	import { connectEvents, type StreamState } from '../../lib/events/stream';
	import { languageSync } from '../../lib/i18n/app';
	import { removals } from '../../lib/accounts/removals.svelte';
	import AccountsSection from '../../lib/settings/AccountsSection.svelte';
	import AppearanceSection from '../../lib/settings/AppearanceSection.svelte';
	import DevicesSection from '../../lib/settings/DevicesSection.svelte';
	import LanguageSection from '../../lib/settings/LanguageSection.svelte';
	import SystemStatusSection from '../../lib/settings/SystemStatusSection.svelte';
	import { createStatusHandlers } from '../../lib/status/handlers';
	import { createJobSync, createReloadSync, type Loaded } from '../../lib/status/sync';

	type Schemas = components['schemas'];

	// Each part loads on its own: a failure shows in that part only.
	let health = $state<Schemas['HealthDto'] | null>(null);
	let healthFailed = $state(false);
	let devices = $state<Loaded<Schemas['DeviceDto'][]>>({ data: null, failed: false });
	let accounts = $state<Loaded<Schemas['AccountsDto']>>({ data: null, failed: false });
	let jobs = $state<Loaded<Schemas['JobDto'][]>>({ data: null, failed: false });
	let stream = $state<StreamState>('connecting');

	// Loads and events race (separate connections): the sync modules reconcile them.
	const accountSync = createReloadSync(
		async () => (await api.GET('/api/v1/accounts')).data ?? null,
		(state) => (accounts = state)
	);
	const deviceSync = createReloadSync(
		async () => (await api.GET('/api/v1/devices')).data ?? null,
		(state) => (devices = state)
	);
	const jobSync = createJobSync(
		async () => {
			const { data } = await api.GET('/api/v1/jobs');
			if (data) removals.running(data);
			return data ?? null;
		},
		(state) => (jobs = state)
	);

	async function loadHealth() {
		try {
			const { data } = await api.GET('/api/v1/health');
			health = data ?? null;
			healthFailed = !data;
		} catch {
			healthFailed = true;
		}
	}

	const { onConnect, onEvent } = createStatusHandlers({
		loadHealth,
		deviceSync,
		accountSync,
		removals,
		jobSync,
		languageSync
	});

	function onremove(account: { id: number; email: string }, jobId: number | null) {
		if (jobId !== null) void removals.start(jobId, account);
		accountSync.changed();
	}

	$effect(() => {
		const controller = new AbortController();
		void connectEvents({
			tokens: session.tokens,
			onConnect,
			onEvent,
			onUnauthorized: () => session.signOut(),
			onState: (state) => (stream = state),
			signal: controller.signal
		});
		return () => controller.abort();
	});
</script>

<svelte:head>
	<title>{m.settings_title()} – {m.app_title()}</title>
</svelte:head>

<main>
	<h1>{m.settings_title()}</h1>
	<AppearanceSection />
	<LanguageSection />
	<AccountsSection {accounts} removals={removals.list} {onremove} ondismiss={removals.dismiss} />
	<DevicesSection {devices} />
	<SystemStatusSection {health} {healthFailed} {jobs} {stream} />
</main>

<style>
	main {
		width: 100%;
		max-width: 40rem;
		margin: 0 auto;
		padding: 1.75rem 1.125rem;
	}
	h1 {
		margin-bottom: 1.25rem;
	}
</style>

<script lang="ts">
	import { onMount, tick } from 'svelte';
	import { m } from '#lib/paraglide/messages.js';
	import PageTitle from '../../lib/nav/PageTitle.svelte';
	import { api } from '../../lib/api/app';
	import type { components } from '../../lib/api/schema';
	import { events } from '../../lib/events/hub.svelte';
	import { languageSync } from '../../lib/i18n/app';
	import { mode } from '../../lib/mode/mode.svelte';
	import { removals } from '../../lib/accounts/removals.svelte';
	import AccountsSection from '../../lib/settings/AccountsSection.svelte';
	import AuditSection from '../../lib/settings/AuditSection.svelte';
	import AppearanceSection from '../../lib/settings/AppearanceSection.svelte';
	import DevicesSection from '../../lib/settings/DevicesSection.svelte';
	import LanguageSection from '../../lib/settings/LanguageSection.svelte';
	import SortingSection from '../../lib/settings/SortingSection.svelte';
	import SyncSection from '../../lib/settings/SyncSection.svelte';
	import SystemStatusSection from '../../lib/settings/SystemStatusSection.svelte';
	import TagsSection from '../../lib/settings/TagsSection.svelte';
	import { createStatusHandlers } from '../../lib/status/handlers';
	import { resync } from '../../lib/sync/resync.svelte';
	import { createJobSync, createReloadSync, type Loaded } from '../../lib/status/sync';

	type Schemas = components['schemas'];

	// Each part loads on its own: a failure shows in that part only.
	let health = $state<Schemas['HealthDto'] | null>(null);
	let healthFailed = $state(false);
	let devices = $state<Loaded<Schemas['DeviceDto'][]>>({ data: null, failed: false });
	let accounts = $state<Loaded<Schemas['AccountsDto']>>({ data: null, failed: false });
	let sync = $state<Loaded<Schemas['SyncStatusDto']>>({ data: null, failed: false });
	let tags = $state<Loaded<Schemas['TagDto'][]>>({ data: null, failed: false });
	let jobs = $state<Loaded<Schemas['JobDto'][]>>({ data: null, failed: false });

	// Loads and events race (separate connections): the sync modules reconcile them.
	const accountSync = createReloadSync(
		async () => (await api.GET('/api/v1/accounts')).data ?? null,
		(state) => (accounts = state)
	);
	const deviceSync = createReloadSync(
		async () => (await api.GET('/api/v1/devices')).data ?? null,
		(state) => (devices = state)
	);
	const syncSync = createReloadSync(
		async () => (await api.GET('/api/v1/sync')).data ?? null,
		(state) => (sync = state)
	);
	const tagSync = createReloadSync(
		async () => (await api.GET('/api/v1/tags')).data ?? null,
		(state) => (tags = state)
	);
	const jobSync = createJobSync(
		async () => {
			const { data } = await api.GET('/api/v1/jobs');
			if (data) {
				removals.running(data);
				resync.running(data);
			}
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
		syncSync,
		tagSync,
		removals,
		resync,
		jobSync,
		languageSync
	});

	function onremove(account: { id: number; email: string }, jobId: number | null) {
		if (jobId !== null) void removals.start(jobId, account);
		accountSync.changed();
	}

	// Coming from Home, the page of a tag, the simulation badge or the audit log: the parts above
	// the section load after the scroll to the anchor, and would push it away.
	let target: string | undefined;
	$effect(() => {
		const loaded = [accounts, sync, tags, devices].every((part) => part.data || part.failed);
		const known = mode.current !== null || mode.failed;
		if (!target || !loaded || !known) return;
		const section = target;
		target = undefined;
		void tick().then(() => document.getElementById(section)?.scrollIntoView());
	});

	onMount(() => {
		target = ['accounts', 'sync', 'tags', 'sorting'].find((id) => location.hash === `#${id}`);
		// A stream already open connected before this page could hear it.
		if (events.state === 'connected') onConnect();
		return events.subscribe({ onConnect, onEvent });
	});
</script>

<PageTitle title={m.settings_title()} />

<main>
	<h1>{m.settings_title()}</h1>
	<AppearanceSection />
	<LanguageSection />
	<AccountsSection
		{accounts}
		jobs={jobs.data ?? []}
		removals={removals.list}
		{onremove}
		ondismiss={removals.dismiss}
		onhistory={() => void accountSync.load()}
	/>
	<SyncSection
		{sync}
		{accounts}
		job={resync.job}
		onpaused={() => syncSync.changed()}
		onresync={(id: number) => void resync.start(id)}
		onconfirmed={() => accountSync.changed()}
	/>
	<SortingSection />
	<TagsSection {tags} />
	<DevicesSection {devices} onreload={() => deviceSync.changed()} />
	<SystemStatusSection {health} {healthFailed} {jobs} stream={events.state} />
	<AuditSection />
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

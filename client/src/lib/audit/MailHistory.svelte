<!-- The entries of the log about one mail. -->
<script lang="ts">
	import { onMount } from 'svelte';
	import { m } from '#lib/paraglide/messages.js';
	import { api } from '../api/app';
	import type { components } from '../api/schema';
	import { events } from '../events/hub.svelte';
	import { formatNumber } from '../i18n/format';
	import { locale } from '../i18n/locale.svelte';
	import { grouped } from '../status/grouped';
	import { Button, ErrorMessage } from '../ui';
	import AuditEntries from './AuditEntries.svelte';
	import { createAuditLog } from './log.svelte';

	interface Props {
		id: number;
		tags: components['schemas']['TagDto'][];
	}

	let { id, tags }: Props = $props();

	const log = createAuditLog(
		async (query) => (await api.GET('/api/v1/audit', { params: { query } })).data ?? null
	);
	const known = $derived({ tags, accounts: [], thisMail: true });

	const empty = $derived(log.loaded && log.items.length === 0);
	const status = $derived.by(() => {
		if (log.loading) return m.status_loading();
		if (!log.loaded) return '';
		if (empty) return m.history_nothing();
		return m.audit_shown({
			count: log.items.length,
			countText: formatNumber(log.items.length, locale.current)
		});
	});

	onMount(() => {
		void log.open({ resource: 'mail', resource_id: String(id), limit: 50 });
		// No event says that the log grew: any of them may mean it.
		const newest = grouped(() => void log.refresh());
		const leave = events.subscribe({ onConnect: newest.soon, onEvent: newest.soon });
		return () => {
			newest.stop();
			leave();
		};
	});
</script>

<!-- It scrolls alone: the button that closes stays in sight. -->
<div class="history">
	<!-- Always there, so that a screen reader hears what changes in it. -->
	<p role="status" class:unseen={!log.loading && !empty}>{status}</p>
	{#if log.failed}
		<div class="failure">
			<ErrorMessage>{m.history_failed()}</ErrorMessage>
			<Button onclick={() => void log.retry()}>{m.audit_try_again()}</Button>
		</div>
	{/if}
	<AuditEntries {log} {known} level={3} />
</div>

<style>
	.history {
		position: relative;
		/* On a phone on its side, what is left beside the title and the button. */
		max-height: min(60dvh, 100dvh - 12rem);
		/* The highlight of a row goes a little past its text. */
		margin-inline: -0.5rem;
		padding-inline: 0.5rem;
		overflow-y: auto;
		overscroll-behavior: contain;
	}
	.unseen {
		position: absolute;
		overflow: hidden;
		width: 1px;
		height: 1px;
		clip-path: inset(50%);
		white-space: nowrap;
	}
	.failure {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: 0.75rem;
	}
</style>

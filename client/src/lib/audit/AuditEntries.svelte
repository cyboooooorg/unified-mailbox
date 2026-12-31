<!-- The entries of a log by day, and the button that brings the older ones. -->
<script lang="ts">
	import { onMount, tick } from 'svelte';
	import { m } from '#lib/paraglide/messages.js';
	import { formatDate } from '../i18n/format';
	import { locale } from '../i18n/locale.svelte';
	import { Button, ErrorMessage } from '../ui';
	import AuditRow from './AuditRow.svelte';
	import { byDay, type Day } from './days';
	import type { AuditLog } from './log.svelte';
	import type { Known } from './sentence';

	interface Props {
		log: AuditLog;
		known: Omit<Known, 'language'>;
		/** Of the headings of the days. */
		level?: 2 | 3;
	}

	let { log, known, level = 2 }: Props = $props();

	/** The minutes pass: "today" becomes "yesterday". */
	let now = $state(new Date());
	const days = $derived(byDay(log.items, now));
	$effect(() => {
		// An entry read just after midnight is of a day the clock has not seen.
		if (log.items.length > 0) now = new Date();
	});
	const heading = ({ named, at }: Day) =>
		named === 'today'
			? m.period_today()
			: named === 'yesterday'
				? m.audit_yesterday()
				: formatDate(at, locale.current);

	/** After the last page the button is gone: the focus goes to the first entry it brought. */
	async function showMore(event: MouseEvent): Promise<void> {
		const button = event.currentTarget as HTMLElement;
		const last = log.items.at(-1)?.id;
		// The user may take the focus elsewhere meanwhile, and keeps it. Once the button is
		// gone, it is the dialog around, if any, that moves the focus.
		let taken = false;
		const moved = () => {
			if (button.isConnected) taken = document.activeElement !== button;
		};
		document.addEventListener('focusin', moved);
		await log.more();
		await tick();
		document.removeEventListener('focusin', moved);
		if (taken || log.hasMore || log.moreFailed) return;
		if (!log.items.some(({ id }) => id === last)) return;
		const first = log.items.find(({ id }) => id < last!);
		const row = first && document.querySelector<HTMLElement>(`[data-entry="${first.id}"]`);
		(row?.querySelector('button') ?? row)?.focus();
	}

	onMount(() => {
		const clock = setInterval(() => (now = new Date()), 60_000);
		const shown = () => {
			if (document.visibilityState === 'visible') now = new Date();
		};
		document.addEventListener('visibilitychange', shown);
		return () => {
			document.removeEventListener('visibilitychange', shown);
			clearInterval(clock);
		};
	});
</script>

{#each days as day (day.key)}
	<section>
		<svelte:element this={`h${level}`} class="day">{heading(day)}</svelte:element>
		<ul>
			{#each day.entries as entry (entry.id)}
				<AuditRow {entry} {known} />
			{/each}
		</ul>
	</section>
{/each}

{#if log.moreFailed}
	<div class="failure">
		<ErrorMessage>{m.audit_more_failed()}</ErrorMessage>
	</div>
{/if}
<!-- One button whatever happens, so that it keeps the focus. Never disabled, which would
drop it: a second press while loading does nothing. -->
{#if log.hasMore}
	<div class="more">
		<Button aria-disabled={log.loadingMore} onclick={showMore}>
			{log.loadingMore
				? m.inbox_loading_more()
				: log.moreFailed
					? m.audit_try_again()
					: m.audit_more()}
		</Button>
	</div>
{/if}

<style>
	.failure {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: 0.75rem;
		margin-block: 0.75rem;
	}
	.day {
		margin-top: 1.25rem;
		font-size: var(--small);
		color: var(--mute);
		margin-bottom: 0.375rem;
	}
	ul {
		margin: 0;
		padding: 0;
	}
	.more {
		display: flex;
		justify-content: center;
		margin-top: 1rem;
	}
	.more :global([aria-disabled='true']) {
		opacity: 0.5;
		cursor: default;
	}
</style>

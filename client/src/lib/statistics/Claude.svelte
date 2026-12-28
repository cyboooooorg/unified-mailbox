<!-- The model, and what it costs: dollars through the API, a share of its limits with a subscription. -->
<script lang="ts">
	import type { components } from '../api/schema';
	import { locale } from '../i18n/locale.svelte';
	import { m } from '#lib/paraglide/messages.js';
	import { formatCost, formatMoment, formatMonth, formatShare, modelName } from './format';

	let { claude, now }: { claude: components['schemas']['ClassifierStatusDto']; now: Date } =
		$props();

	const language = $derived(locale.current);
	const later = (time: string | null | undefined) =>
		time && new Date(time) > now ? formatMoment(time, now, language) : null;
	const paused = $derived(later(claude.paused_until));
	/** A period that ended since the page was loaded says nothing any more. */
	const windows = $derived(claude.usage?.windows.filter(({ resets_at }) => later(resets_at)) ?? []);
	const model = $derived(modelName(claude.model));
	const NAMES = {
		five_hour: () => m.statistics_five_hour(),
		seven_day: () => m.statistics_seven_day()
	};
</script>

{#snippet bar(share: number)}
	<span class="track" aria-hidden="true">
		<span class="used" style:--share={Math.min(share, 1)}></span>
	</span>
{/snippet}

<p>
	{claude.engine === 'api'
		? m.statistics_by_api({ model })
		: m.statistics_by_subscription({ model })}
</p>
{#if paused}<p>{m.statistics_paused({ time: paused })}</p>{/if}

{#if claude.engine === 'claude_code'}
	{#each windows as { window, utilization, resets_at } (window)}
		<div class="limit">
			<p class="line">
				<span>{NAMES[window]()}</span>
				<b>{formatShare(utilization, language)}</b>
			</p>
			{@render bar(utilization)}
			<p class="mute">
				{m.statistics_resets({ time: formatMoment(resets_at, now, language) })}
			</p>
		</div>
	{:else}
		<p class="mute">{m.statistics_no_usage()}</p>
	{/each}
	{#if claude.usage && windows.length > 0}
		<p class="mute">
			{m.statistics_observed({ time: formatMoment(claude.usage.observed_at, now, language) })}
		</p>
	{/if}
{/if}

<!-- With a subscription, only what the API cost earlier in the month. -->
{#if claude.engine === 'api' || claude.spent_nanodollars > 0}
	{@const budget = claude.budget_nanodollars}
	<div class="limit">
		<p class="line">
			<span>{m.statistics_spent({ month: formatMonth(claude.month, language) })}</span>
			<b>{formatCost(claude.spent_nanodollars, language)}</b>
		</p>
		{#if budget}
			{@render bar(claude.spent_nanodollars / budget)}
			<p class="mute">{m.statistics_budget({ budget: formatCost(budget, language) })}</p>
		{:else}
			<p class="mute">{m.statistics_no_budget()}</p>
		{/if}
	</div>
{/if}
{#if claude.reached}<p>{m.statistics_reached()}</p>{/if}

<style>
	p {
		margin-block: 0.375rem;
	}
	.limit {
		margin-block: 0.875rem;
	}
	.line {
		display: flex;
		flex-wrap: wrap;
		justify-content: space-between;
		gap: 0 1rem;
	}
	.mute {
		color: var(--mute);
		font-size: var(--small);
	}
	.track {
		display: block;
		height: 0.5rem;
		overflow: hidden;
		border: 1px solid var(--mute);
		border-radius: 0.25rem;
	}
	.used {
		display: block;
		width: calc(var(--share) * 100%);
		height: 100%;
		background: var(--accent);
		forced-color-adjust: none;
	}
</style>

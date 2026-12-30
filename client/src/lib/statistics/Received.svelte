<!--
	The mails of the last seven days: a column for each, then a bar for each tag of the day
	chosen, or of the seven. The name of a tag is above its bar: the colours alone are too close
	to each other, and the user may change them.
-->
<script lang="ts">
	import ChevronRight from '@lucide/svelte/icons/chevron-right';
	import { formatNumber } from '../i18n/format';
	import { locale } from '../i18n/locale.svelte';
	import { m } from '#lib/paraglide/messages.js';
	import { toSearch } from '../inbox/filters';
	import { tagName } from '../inbox/names';
	import { formatPart, longDay, shortDay } from './format';
	import { together, type StatisticsData } from './load';
	import { numbers } from './numbers';

	let { days, tags, only }: Pick<StatisticsData, 'days' | 'tags' | 'only'> = $props();

	let picked = $state<string | null>(null);
	/** A day that left the chart at midnight is no longer chosen. */
	const chosen = $derived(days.find(({ day }) => day === picked) ?? null);
	const day = $derived(chosen?.day ?? null);
	const shown = $derived(together(chosen ? [chosen] : days));
	const highest = $derived(Math.max(...days.map(({ counts }) => counts.total)));
	const longest = $derived(Math.max(...shown.tags.map(({ count }) => count)));

	const number = (count: number) => formatNumber(count, locale.current);
	const mails = (count: number) =>
		count === 1 ? m.inbox_count_one() : m.inbox_count({ count: number(count) });
	const color = (key: string | null) => tags.find((tag) => tag.key === key)?.color ?? 'var(--mute)';
	const name = (key: string | null) =>
		key === null ? m.statistics_not_sorted() : tagName(key, tags);

	const isToday = (one: string) => one === days.at(-1)?.day;
	const fullDay = (one: string) =>
		isToday(one)
			? `${m.statistics_today()}, ${longDay(one, locale.current)}`
			: longDay(one, locale.current);
</script>

{#if highest === 0}
	<p class="mute">{only ? m.statistics_none_counted() : m.statistics_none()}</p>
{:else}
	<div class="beside">
		<div class="chart" role="group" aria-label={m.statistics_days()}>
			{#each days as { day: one, counts } (one)}
				<button
					type="button"
					aria-pressed={one === day}
					aria-label={m.statistics_day({
						day: fullDay(one),
						mails: mails(counts.total)
					})}
					onclick={() => (picked = one === day ? null : one)}
				>
					<span class="plot">
						<span class="total">{number(counts.total)}</span>
						{#if counts.total > 0}
							<span class="column" style:--height={counts.total / highest}></span>
						{/if}
					</span>
					<span class="day">
						{isToday(one) ? m.statistics_today() : shortDay(one, locale.current)}
					</span>
				</button>
			{/each}
		</div>

		<!-- The links are fixed app paths: there is nothing to resolve against a base. -->
		<!-- eslint-disable svelte/no-navigation-without-resolve -->
		<div class="list">
			<p class="shown" role="status">
				<b>{day ? fullDay(day) : m.statistics_whole_week()}</b>
				{#if shown.total > 0}
					<a href="/inbox{toSearch(numbers.received(day, only))}">{mails(shown.total)}</a>
				{:else}
					<span class="mute">{mails(0)}</span>
				{/if}
			</p>
			<ul>
				{#each shown.tags as { tag, count } (tag)}
					<li>
						<a class="row" href="/inbox{toSearch(numbers.receivedAs(day, tag ?? null, only))}">
							<span class="grow">{name(tag ?? null)}</span>
							<span class="percent">{formatPart(count, shown.total, locale.current)}</span>
							<b>{number(count)}</b>
							<ChevronRight size={19} aria-hidden="true" />
							<span class="bar" style:--part={count / longest} style:--tag={color(tag ?? null)}
							></span>
						</a>
					</li>
				{/each}
			</ul>
		</div>
	</div>
{/if}

<style>
	.chart {
		display: flex;
		gap: 0.125rem;
	}
	@media (min-width: 900px) {
		.beside {
			display: grid;
			grid-template-columns: repeat(2, minmax(0, 1fr));
			gap: 3rem;
			align-items: start;
		}
	}
	button {
		flex: 1;
		min-width: 0;
		padding: 0.375rem 0 0.5rem;
		border: 0;
		border-radius: var(--radius);
		background: none;
		cursor: pointer;
	}
	button[aria-pressed='true'] {
		background: var(--sel);
		box-shadow: inset 0 -0.1875rem var(--accent);
		font-weight: 600;
	}
	@media (hover: hover) {
		button:hover {
			background: var(--sel);
		}
	}
	.plot {
		display: flex;
		flex-direction: column;
		align-items: center;
		justify-content: flex-end;
		height: 11rem;
		border-bottom: 1px solid var(--line);
	}
	/* With large text, seven of them still fit side by side. */
	.total,
	.day {
		font-size: min(var(--small), 3.4vw);
		font-variant-numeric: tabular-nums;
	}
	.day {
		display: block;
		margin-top: 0.25rem;
		color: var(--mute);
	}
	button[aria-pressed='true'] .day {
		color: inherit;
	}
	/* The number above keeps its place on the highest one. */
	.column {
		width: min(60%, 2.25rem);
		height: calc(var(--height) * (100% - 1.75rem));
		min-height: 3px;
		border-radius: 4px 4px 0 0;
		background: var(--mute);
		/* Behind the bars of the tags, which have the colours. */
		opacity: 0.8;
	}
	.column,
	.bar {
		/* Their colour is what is shown. */
		forced-color-adjust: none;
	}
	.shown {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		justify-content: space-between;
		gap: 0 1rem;
		min-height: 2.75rem;
		margin-top: 0.75rem;
	}
	/* Beside the chart, not under it. */
	@media (min-width: 900px) {
		.shown {
			margin-top: 0;
		}
	}
	.shown a {
		display: inline-flex;
		align-items: center;
		min-height: 2.75rem;
		text-decoration: underline;
		text-underline-offset: 0.2em;
	}
	.list {
		container-type: inline-size;
	}
	/* The bars part the rows: no line between them. */
	.list li {
		border-bottom: 0;
	}
	.list .row {
		display: grid;
		grid-template-columns: minmax(0, 1fr) auto auto auto;
		gap: 0.25rem 0.625rem;
	}
	.percent {
		color: var(--mute);
		font-size: var(--small);
		font-variant-numeric: tabular-nums;
	}
	.row b {
		min-width: 2.75rem;
		text-align: right;
	}
	.bar {
		grid-column: 1 / -1;
		width: calc(var(--part) * 100%);
		min-width: 2px;
		height: 0.625rem;
		border-radius: 0 4px 4px 0;
		background: var(--tag);
	}
	@media (forced-colors: active) {
		.column {
			opacity: 1;
		}
	}
	/* With large text on a phone, the numbers beside the name would leave it no width. */
	@container (max-width: 16rem) {
		.list .grow {
			grid-column: 1 / -1;
		}
		.percent {
			grid-column: 2;
		}
	}
</style>

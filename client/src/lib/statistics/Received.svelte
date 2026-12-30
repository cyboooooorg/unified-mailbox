<!--
	The mails of the last seven days: a column for each, then the tags of the day chosen, or of
	the seven. The list gives every colour its name and its number: the colours alone are too
	close to each other, and the user may change them.
-->
<script lang="ts">
	import ChevronRight from '@lucide/svelte/icons/chevron-right';
	import { formatNumber } from '../i18n/format';
	import { locale } from '../i18n/locale.svelte';
	import { m } from '#lib/paraglide/messages.js';
	import { toSearch } from '../inbox/filters';
	import { tagName } from '../inbox/names';
	import { longDay, shortDay } from './format';
	import { together, type StatisticsData } from './load';
	import { numbers } from './numbers';

	let { days, tags, only }: Pick<StatisticsData, 'days' | 'tags' | 'only'> = $props();

	let picked = $state<string | null>(null);
	/** A day that left the chart at midnight is no longer chosen. */
	const chosen = $derived(days.find(({ day }) => day === picked) ?? null);
	const day = $derived(chosen?.day ?? null);
	const shown = $derived(together(chosen ? [chosen] : days));
	const highest = $derived(Math.max(...days.map(({ counts }) => counts.total)));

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

	/** From the bottom of a column: the order of the tags, then the deleted ones, then none. */
	function stacked(counts: (typeof days)[number]['counts']) {
		const place = (key: string | null) => {
			const at = tags.findIndex((tag) => tag.key === key);
			return key === null ? tags.length + 1 : at < 0 ? tags.length : at;
		};
		return counts.tags
			.map(({ tag, count }) => ({ tag: tag ?? null, count }))
			.sort((a, b) => place(a.tag) - place(b.tag));
	}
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
							<span class="column" style:--height={counts.total / highest}>
								{#each stacked(counts) as { tag, count } (tag)}
									<span class="part" style:--count={count} style:--tag={color(tag)}></span>
								{/each}
							</span>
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
		<div>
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
							<span class="dot" style:--tag={color(tag ?? null)}></span>
							<span class="grow">{name(tag ?? null)}</span>
							<b>{number(count)}</b>
							<ChevronRight size={19} aria-hidden="true" />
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
		display: flex;
		flex-direction: column-reverse;
		gap: 2px;
		width: min(60%, 2.25rem);
		height: calc(var(--height) * (100% - 1.75rem));
		min-height: 3px;
		overflow: hidden;
		border-radius: 4px 4px 0 0;
	}
	.part {
		flex: var(--count) 1 0;
		min-height: 1px;
	}
	.part,
	.dot {
		background: var(--tag);
		/* The colours of the tags are what is shown. */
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
	.dot {
		flex: none;
		width: 0.625rem;
		height: 0.625rem;
		border-radius: 50%;
	}
</style>

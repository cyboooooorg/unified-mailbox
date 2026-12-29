<!-- What arrived, what was sorted, what it cost. Each number of mails is a link to them. -->
<script lang="ts">
	import ChevronRight from '@lucide/svelte/icons/chevron-right';
	import { withoutBidi } from '../i18n/bidi';
	import { formatNumber } from '../i18n/format';
	import { locale } from '../i18n/locale.svelte';
	import { m } from '#lib/paraglide/messages.js';
	import { toSearch, type Filters } from '../inbox/filters';
	import { Button, Checkbox, ErrorMessage } from '../ui';
	import ArchiveAll from './ArchiveAll.svelte';
	import Claude from './Claude.svelte';
	import type { StatisticsData } from './load';
	import { numbers } from './numbers';
	import Received from './Received.svelte';

	interface Props {
		data: StatisticsData | null;
		/** `data` may be old, or is missing: a load failed, or the server is out of reach. */
		failed: boolean;
		now: Date;
		/** The mails left out of the statistics are in its numbers. */
		included: boolean;
		oninclude: (included: boolean) => void;
		onretry: () => void;
	}

	let { data, failed, now, included, oninclude, onretry }: Props = $props();
</script>

<!-- The links are fixed app paths: there is nothing to resolve against a base. -->
<!-- eslint-disable svelte/no-navigation-without-resolve -->
{#snippet row(name: string, count: number, filters: Filters, detail = '', archives = '')}
	{#snippet said()}
		<span class="grow">
			<bdi>{name}</bdi>
			{#if detail}<bdi class="detail">{detail}</bdi>{/if}
		</span>
		<b>{formatNumber(count, locale.current)}</b>
	{/snippet}
	<li>
		{#if count > 0}
			<a class="row" href="/inbox{toSearch(filters)}">
				{@render said()}
				<ChevronRight size={17} aria-hidden="true" />
			</a>
		{:else}
			<p class="row none">{@render said()}</p>
		{/if}
		{#if archives}<ArchiveAll address={archives} />{/if}
	</li>
{/snippet}

{#if failed}
	<div class="failed">
		<ErrorMessage>{data ? m.home_stale() : m.statistics_failed()}</ErrorMessage>
		<Button onclick={onretry}>{m.inbox_retry()}</Button>
	</div>
{/if}

{#if data && data.accounts.length === 0}
	<p>{m.inbox_no_account()}</p>
	<a class="row" href="/settings">
		<span class="grow">{m.inbox_connect()}</span>
		<ChevronRight size={17} aria-hidden="true" />
	</a>
{:else if data}
	<!-- With none left out, it would change nothing. -->
	{#if data.leftOut > 0}
		<div class="include">
			<Checkbox
				label={data.leftOut === 1
					? m.statistics_include_one()
					: m.statistics_include({ count: formatNumber(data.leftOut, locale.current) })}
				checked={included}
				onchange={oninclude}
			/>
		</div>
	{/if}
	<div class="sections">
		<section class="wide" aria-labelledby="statistics-week">
			<h2 id="statistics-week">{m.statistics_week()}</h2>
			<Received days={data.days} tags={data.tags} only={data.only} />
		</section>
		<section aria-labelledby="statistics-unread">
			<h2 id="statistics-unread">{m.statistics_unread()}</h2>
			<ul>
				{#each data.accounts as { id, email }, at (id)}
					{@render row(email, data.unread[at], numbers.unread(id))}
				{/each}
			</ul>
		</section>
		<section aria-labelledby="statistics-aside">
			<h2 id="statistics-aside">{m.statistics_aside()}</h2>
			<ul>
				{@render row(m.statistics_spam(), data.spam, numbers.spam)}
				{@render row(m.statistics_phishing(), data.phishing, numbers.phishing)}
			</ul>
		</section>
		<section class="narrows" aria-labelledby="statistics-senders">
			<h2 id="statistics-senders">{m.statistics_senders()}</h2>
			{#if data.senders.length > 0}
				<ul class="senders">
					{#each data.senders as { address, name, count } (address)}
						<!-- A name proves nothing: the address is always there. -->
						{@const shown = withoutBidi(name)}
						{@const plain = withoutBidi(address)}
						{@const detail = shown ? plain : ''}
						{@render row(shown || plain, count, numbers.from(address, data.only), detail, address)}
					{/each}
				</ul>
			{:else}
				<p class="mute">
					{data.only ? m.statistics_no_senders_counted() : m.statistics_no_senders()}
				</p>
			{/if}
		</section>
		<div class="pile">
			<section aria-labelledby="statistics-sorted">
				<h2 id="statistics-sorted">{m.statistics_sorted()}</h2>
				<ul>
					{@render row(m.statistics_sorted_row(), data.sorted, numbers.sorted)}
				</ul>
			</section>
			<section aria-labelledby="statistics-claude">
				<h2 id="statistics-claude">{m.statistics_claude()}</h2>
				<Claude claude={data.claude} {now} />
			</section>
		</div>
	</div>
{:else if !failed}
	<p class="mute" role="status">{m.home_loading()}</p>
{/if}

<style>
	.include {
		margin-bottom: 1.25rem;
	}
	.sections {
		display: grid;
		grid-template-columns: minmax(0, 1fr);
		gap: 2rem 3rem;
	}
	.pile {
		display: grid;
		gap: 2rem;
		align-content: start;
	}
	@media (min-width: 900px) {
		.sections {
			grid-template-columns: repeat(2, minmax(0, 1fr));
		}
		.wide {
			grid-column: 1 / -1;
		}
	}
	h2 {
		margin-bottom: 0.5rem;
	}
	.failed {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		justify-content: space-between;
		gap: 0.5rem 1rem;
		margin-bottom: 1.25rem;
	}
	/* The rows of the page, in every section. */
	section :global(ul) {
		margin: 0;
		padding: 0;
		list-style: none;
	}
	section :global(li) {
		display: flex;
		align-items: center;
		gap: 0.75rem;
		border-bottom: 1px solid var(--line);
	}
	section :global(a),
	a {
		color: inherit;
		text-decoration: none;
	}
	section :global(li > .row) {
		flex: 1;
		min-width: 0;
	}
	section :global(.row),
	.row {
		display: flex;
		align-items: center;
		gap: 0.625rem;
		min-height: 2.75rem;
		padding-block: 0.375rem;
		overflow-wrap: anywhere;
	}
	section :global(.row svg),
	.row :global(svg) {
		flex: none;
	}
	section :global(.row b) {
		font-variant-numeric: tabular-nums;
	}
	section :global(.grow),
	.grow {
		flex: 1;
		min-width: 0;
	}
	section :global(.mute),
	.mute,
	.none,
	.detail {
		color: var(--mute);
	}
	/* "Archive all" stands before the number, which stays in the column of the other sections. */
	.senders {
		display: grid;
		grid-template-columns: minmax(0, 1fr) repeat(3, auto);
		column-gap: 0.625rem;
	}
	.senders > li,
	.senders .row {
		display: grid;
		grid-column: 1 / -1;
		grid-template-columns: subgrid;
		column-gap: 0.625rem;
	}
	.senders .row {
		grid-row: 1;
	}
	.senders b {
		grid-column: 3;
		text-align: right;
	}
	.senders > li > :global(button) {
		grid-row: 1;
		grid-column: 2;
	}
	.narrows {
		container-type: inline-size;
	}
	/* With large text on a phone, the button beside the name would leave it no width. */
	@container (max-width: 16rem) {
		.senders > li {
			row-gap: 0.375rem;
			padding-bottom: 0.75rem;
		}
		.senders > li > :global(button) {
			grid-row: 2;
			grid-column: 1 / -1;
			justify-self: start;
		}
	}
	/* The numbers stay in one column, with or without the arrow of a link. */
	.none {
		padding-right: calc(17px + 0.625rem);
	}
	.detail {
		display: block;
		font-size: var(--small);
	}
	@media (hover: hover) {
		section :global(a.row:hover .grow) {
			text-decoration: underline;
			text-underline-offset: 0.2em;
		}
	}
</style>

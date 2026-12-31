<!-- What needs attention, then the rest. Each number is a link to the mails it counted. -->
<script lang="ts">
	import ChevronDown from '@lucide/svelte/icons/chevron-down';
	import ChevronRight from '@lucide/svelte/icons/chevron-right';
	import Info from '@lucide/svelte/icons/info';
	import TriangleAlert from '@lucide/svelte/icons/triangle-alert';
	import { formatDateTime, formatNumber } from '../i18n/format';
	import { locale } from '../i18n/locale.svelte';
	import { m } from '#lib/paraglide/messages.js';
	import { toSearch, type Filters } from '../inbox/filters';
	import { tagName } from '../inbox/names';
	import { formatMailTime } from '../inbox/time';
	import { withMail } from '../reader/address';
	import { settle } from '../moves/jobs';
	import { Button, ErrorMessage } from '../ui';
	import FollowUp from './FollowUp.svelte';
	import HomeMail from './HomeMail.svelte';
	import type { HomeData, Part } from './load';
	import { sentenceOf, warningsOf, type Sentence, type Warning } from './sentence';
	import { createSettling } from './settling.svelte';

	interface Props {
		data: HomeData | null;
		/** `data` may be old, or is missing: a load failed, or the server is out of reach. */
		failed: boolean;
		now: Date;
		onretry: () => void;
	}

	let { data: loaded, failed, now, onretry }: Props = $props();

	const settling = createSettling(settle);
	let heading = $state<HTMLElement>();
	const data = $derived(
		loaded && {
			...loaded,
			toReply: settling.left(loaded.toReply, loaded.at),
			unanswered: settling.left(loaded.unanswered, loaded.at)
		}
	);

	const inbox = (filters: Filters, mail: number | null = null) =>
		`/inbox${withMail(toSearch(filters), mail)}`;
	const number = (count: number) => formatNumber(count, locale.current);
	const mails = (count: number) =>
		count === 1 ? m.inbox_count_one() : m.inbox_count({ count: number(count) });

	/** The hour of a pause that ends today, else the day too. */
	function hour(time: string): string {
		return new Date(time).toDateString() === now.toDateString()
			? formatMailTime(time, now, locale.current)
			: formatDateTime(time, locale.current);
	}

	const sentence = $derived(data && sentenceOf(data, failed));
	const warnings = $derived(data && sentence && warningsOf(data, now, sentence.kind));

	/** What the message says around the number, which is a link. */
	const around = $derived(
		(data?.attention.total === 1 ? m.home_attention_one : m.home_attention)({
			mails: '\u0000'
		}).split('\u0000')
	);

	function say(what: Sentence): string {
		switch (what.kind) {
			case 'no_account':
				return m.inbox_no_account();
			case 'no_tag':
				return m.home_no_tag();
			case 'waiting':
				return what.count === 1
					? m.home_waiting_one()
					: m.home_waiting({ count: number(what.count) });
			case 'to_reply':
				return what.count === 1
					? m.home_to_reply_one()
					: m.home_to_reply({ count: number(what.count) });
			case 'unsorted':
				return m.home_unsorted();
			case 'first_sync':
				return m.home_first_sync();
			case 'so_far':
				return m.home_so_far();
			case 'nothing':
				return m.home_nothing();
			case 'attention':
				return '';
		}
	}

	function warn(warning: Warning, home: HomeData): { text: string; href: string | null } {
		const one = 'count' in warning && warning.count === 1;
		const count = 'count' in warning ? number(warning.count) : '';
		switch (warning.kind) {
			case 'reconnect':
				return { text: m.home_warn_reconnect({ email: warning.email }), href: '/settings' };
			case 'out_of_reach':
				return { text: m.home_warn_out_of_reach({ email: warning.email }), href: '/settings' };
			case 'paused':
				return { text: m.home_warn_paused(), href: '/settings#sync' };
			case 'prune':
				return { text: m.home_warn_prune({ email: warning.email }), href: '/settings#sync' };
			case 'waiting': {
				const text = one ? m.home_warn_waiting_one() : m.home_warn_waiting({ count });
				const { until } = warning;
				return {
					text: until ? `${text} ${m.home_warn_until({ time: hour(until) })}` : text,
					href: null
				};
			}
			case 'claude_paused':
				return { text: m.home_warn_until({ time: hour(warning.until) }), href: null };
			case 'failed':
				return {
					text: one ? m.home_warn_failed_one() : m.home_warn_failed({ count }),
					href: inbox(home.filters.failed)
				};
			case 'phishing':
				return {
					text: one ? m.home_warn_phishing_one() : m.home_warn_phishing({ count }),
					href: inbox(home.filters.phishing)
				};
		}
	}

	/** The line that gathers several warnings: a few words each, one for all the accounts. */
	function gathered(all: Warning[]): string {
		const accounts = all.filter(({ kind }) => kind === 'out_of_reach').length;
		const words = all.flatMap((warning) => {
			const one = 'count' in warning && warning.count === 1;
			const count = 'count' in warning ? number(warning.count) : '';
			switch (warning.kind) {
				case 'waiting':
					return one ? m.home_warn_short_waiting_one() : m.home_warn_short_waiting({ count });
				case 'claude_paused':
					return m.home_warn_short_claude_paused();
				case 'failed':
					return one ? m.home_warn_short_failed_one() : m.home_warn_short_failed({ count });
				// Counted above, or never gathered: a new kind does not compile without its words.
				case 'out_of_reach':
				case 'reconnect':
				case 'paused':
				case 'prune':
				case 'phishing':
					return [];
			}
		});
		if (accounts === 1) words.unshift(m.home_warn_short_out_of_reach_one());
		if (accounts > 1) words.unshift(m.home_warn_short_out_of_reach({ count: number(accounts) }));
		return words.join(', ');
	}
</script>

<!-- The links are fixed app paths: there is nothing to resolve against a base. -->
<!-- eslint-disable svelte/no-navigation-without-resolve -->
{#if failed}
	<div class="failed">
		<ErrorMessage>{data ? m.home_stale() : m.home_failed()}</ErrorMessage>
		<Button onclick={onretry}>{m.inbox_retry()}</Button>
	</div>
{/if}

{#snippet line(warning: Warning, home: HomeData, Icon: typeof Info | null)}
	{@const { text, href } = warn(warning, home)}
	{#if href}
		<a class="row" class:phishing={warning.kind === 'phishing'} {href}>
			{#if Icon}<Icon size={19} aria-hidden="true" />{/if}
			<span class="grow">{text}</span>
			<ChevronRight size={19} aria-hidden="true" />
		</a>
	{:else}
		<p class="row">
			{#if Icon}<Icon size={19} aria-hidden="true" />{/if}<span>{text}</span>
		</p>
	{/if}
{/snippet}

{#if data && sentence && warnings}
	{@const { filters, attention, sorted } = data}
	{@const { toDo, toKnow } = warnings}
	{#if toDo.length + toKnow.length > 0}
		<ul class="warnings" aria-label={m.home_warnings()}>
			{#each toDo as warning, at (at)}
				<li>{@render line(warning, data, TriangleAlert)}</li>
			{/each}
			{#if toKnow.length === 1}
				<li>{@render line(toKnow[0], data, Info)}</li>
			{:else if toKnow.length > 1}
				<li>
					<details>
						<summary class="row">
							<Info size={19} aria-hidden="true" />
							<span class="grow gathered">{gathered(toKnow)}</span>
							<ChevronDown size={19} aria-hidden="true" />
						</summary>
						<ul>
							{#each toKnow as warning, at (at)}
								<li>{@render line(warning, data, null)}</li>
							{/each}
						</ul>
					</details>
				</li>
			{/if}
		</ul>
	{/if}

	{#if sentence.kind === 'attention' && filters.attention}
		<h1 tabindex="-1" bind:this={heading}>
			{around[0]}<a href={inbox(filters.attention)}>
				<mark>{mails(attention.total)}</mark>
			</a>{around[1]}
		</h1>
		<ul class="mails">
			{#each attention.mails as mail (mail.id)}
				<li>
					<HomeMail {mail} {now} href={inbox(filters.attention, mail.id)} />
				</li>
			{/each}
		</ul>
		{#if attention.total > attention.mails.length}
			<a class="row all" href={inbox(filters.attention)}>
				<span class="grow">{m.home_see_all({ count: number(attention.total) })}</span>
				<ChevronRight size={19} aria-hidden="true" />
			</a>
		{/if}
	{:else}
		<h1 tabindex="-1" bind:this={heading}>{say(sentence)}</h1>
		{#if sentence.kind === 'no_account'}
			<a class="row all" href="/settings">
				<span class="grow">{m.inbox_connect()}</span>
				<ChevronRight size={19} aria-hidden="true" />
			</a>
		{/if}
	{/if}

	{#each [{ title: m.filters_to_reply(), part: data.toReply, of: filters.toReply }, { title: m.filters_waiting(), part: data.unanswered, of: filters.unanswered }] as { title, part, of } (title)}
		{#if part.total > 0}
			<FollowUp
				{title}
				count={mails(part.total)}
				mails={part.mails}
				{now}
				href={(id: number | null) => inbox(of, id)}
				onsettle={(mail: Part['mails'][number]) => void settling.settle(mail)}
				onempty={() => heading?.focus({ preventScroll: true })}
			/>
		{/if}
	{/each}

	{#if filters.toRead && data.toRead > 0}
		<a class="read" href={inbox(filters.toRead)}>
			<span class="grow">
				{data.toRead === 1 ? m.home_to_read_one() : m.home_to_read({ count: number(data.toRead) })}
				<span class="names">
					{filters.toRead.tags.map((key) => tagName(key, data.tags)).join(', ')}
				</span>
			</span>
			<ChevronRight size={19} aria-hidden="true" />
		</a>
	{/if}

	{#if sorted.total > 0 || data.spam > 0}
		<section aria-labelledby="home-sorted">
			<div class="title">
				<h2 id="home-sorted">{m.home_sorted()}</h2>
				{#if sorted.total > 0}
					<a class="total" href={inbox(filters.sorted)}>{mails(sorted.total)}</a>
				{/if}
			</div>
			{#if sorted.tags.length > 0}
				<ul class="tags">
					{#each sorted.tags as { tag, count } (tag)}
						{#if tag}
							<li>
								<a href={inbox(filters.sortedAs(tag))}>
									<span
										class="dot"
										style:--tag={data.tags.find((one) => one.key === tag)?.color ?? 'var(--mute)'}
									></span>
									<b>{number(count)}</b>
									<span class="name">{tagName(tag, data.tags)}</span>
								</a>
							</li>
						{/if}
					{/each}
				</ul>
			{/if}
			{#if data.spam > 0}
				<a class="row mute" href={inbox(filters.spam)}>
					<span class="grow">
						{data.spam === 1 ? m.home_spam_one() : m.home_spam({ count: number(data.spam) })}
					</span>
					<ChevronRight size={19} aria-hidden="true" />
				</a>
			{/if}
		</section>
	{/if}

	{#if data.accounts.length > 0}
		<a class="row end" href="/statistics">
			<span class="grow">{m.statistics_title()}</span>
			<ChevronRight size={19} aria-hidden="true" />
		</a>
	{/if}
{:else if !failed}
	<p class="mute" role="status">{m.home_loading()}</p>
{/if}

<style>
	ul {
		margin: 0;
		padding: 0;
		list-style: none;
	}
	a {
		color: inherit;
		text-decoration: none;
	}
	a :global(svg),
	p :global(svg),
	summary :global(svg) {
		flex: none;
	}
	.grow {
		flex: 1;
		min-width: 0;
	}
	.mute,
	.names {
		color: var(--mute);
	}
	.row {
		display: flex;
		align-items: center;
		gap: 0.625rem;
		min-height: 2.75rem;
		padding-block: 0.375rem;
		overflow-wrap: anywhere;
	}
	.failed {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		justify-content: space-between;
		gap: 0.5rem 1rem;
		margin-bottom: 1.25rem;
	}
	.warnings {
		margin-bottom: 1.5rem;
		padding: 0.25rem 0.875rem;
		border: 1px solid var(--line);
		border-radius: var(--radius-large);
	}
	/* The icon only: a fraud then stands out from the other warnings. */
	.phishing > :global(svg:first-child) {
		color: var(--danger);
	}
	.warnings li + li,
	details li {
		border-top: 1px solid var(--line);
	}
	summary {
		cursor: pointer;
		list-style: none;
	}
	summary::-webkit-details-marker {
		display: none;
	}
	/* Whichever word comes first. */
	.gathered::first-letter {
		text-transform: uppercase;
	}
	details[open] > summary > :global(svg:last-child) {
		transform: rotate(180deg);
	}
	/* Under the words of the line that opens it: its icon and its gap. */
	details ul {
		padding-left: calc(19px + 0.625rem);
	}
	h1 {
		margin-bottom: 0.75rem;
		font-size: 2.625rem;
		font-weight: 750;
		line-height: 1.15;
	}
	:global(:root[data-density='compact']) h1 {
		font-size: 1.875rem;
	}
	@media (max-width: 599.98px) {
		h1,
		:global(:root[data-density='compact']) h1 {
			/* With large text, its longest word still fits. */
			font-size: min(2.0625rem, 14vw);
		}
	}
	mark {
		padding: 0 0.25rem;
		border-radius: var(--radius);
		background: var(--hl);
		color: var(--on-hl);
	}
	h1 a {
		position: relative;
		white-space: nowrap;
	}
	/* A finger needs 44 px. */
	h1 a::after {
		position: absolute;
		inset: -0.375rem 0;
		content: '';
	}
	.mails li {
		border-bottom: 1px solid var(--line);
	}
	.names {
		font-size: var(--small);
	}
	.all {
		font-weight: 600;
	}
	.read {
		display: flex;
		align-items: center;
		gap: 0.625rem;
		margin-top: 1.5rem;
		padding: 0.75rem 0.875rem;
		border-radius: var(--radius-large);
		background: var(--sel);
		font-weight: 600;
	}
	.names {
		display: block;
		font-weight: 400;
		overflow-wrap: anywhere;
	}
	.end {
		margin-top: 2rem;
		border-top: 1px solid var(--line);
	}
	section {
		margin-top: 2rem;
	}
	.title {
		display: flex;
		flex-wrap: wrap;
		align-items: baseline;
		justify-content: space-between;
		gap: 0 1rem;
	}
	.total {
		display: inline-flex;
		align-items: center;
		min-height: 2.75rem;
		text-decoration: underline;
		text-underline-offset: 0.2em;
	}
	/* The pills are 32 px high and catch 44: the gap keeps them from overlapping. */
	.tags {
		display: flex;
		flex-wrap: wrap;
		gap: 0.75rem 0.5rem;
		margin-block: 0.375rem 0.625rem;
	}
	.tags li {
		max-width: 100%;
	}
	.tags a {
		position: relative;
		display: inline-flex;
		align-items: center;
		gap: 0.375rem;
		max-width: 100%;
		min-height: 2rem;
		padding: 0.25rem 0.75rem;
		border: 1px solid var(--mute);
		border-radius: calc(var(--radius) * 2);
		font-size: 0.875rem;
	}
	.tags a::after {
		position: absolute;
		inset: calc(-0.375rem - 1px) 0;
		content: '';
	}
	.dot {
		flex: none;
		width: 0.5rem;
		height: 0.5rem;
		border-radius: 50%;
		background: var(--tag);
	}
	.name {
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
	}
	@media (hover: hover) {
		a.row:hover .grow,
		summary:hover .grow,
		.read:hover .grow,
		h1 a:hover {
			text-decoration: underline;
			text-underline-offset: 0.2em;
		}
		.tags a:hover {
			background: var(--sel);
		}
	}
</style>

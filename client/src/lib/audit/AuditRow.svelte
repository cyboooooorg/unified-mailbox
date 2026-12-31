<!-- One entry of the log: when, what, and what a press unfolds. -->
<script lang="ts">
	import ChevronDown from '@lucide/svelte/icons/chevron-down';
	import { formatDateTime, formatTime } from '../i18n/format';
	import { locale } from '../i18n/locale.svelte';
	import { m } from '#lib/paraglide/messages.js';
	import type { AuditEntry } from './log.svelte';
	import { tell, type Known } from './sentence';

	interface Props {
		entry: AuditEntry;
		known: Omit<Known, 'language'>;
	}

	let { entry, known }: Props = $props();

	let open = $state(false);
	const told = $derived(tell(entry, { ...known, language: locale.current }));
	const unfolds = $derived(told.lines.length > 0 || told.link !== null);
</script>

<!-- Focused from the page when its last page was asked for. -->
<li class="entry" data-entry={entry.id} tabindex="-1">
	<time datetime={entry.at} title={formatDateTime(entry.at, locale.current)}>
		{formatTime(entry.at, locale.current)}
	</time>
	<div class="what">
		{#if unfolds}
			<button type="button" aria-expanded={open} onclick={() => (open = !open)}>
				<span>{told.sentence}</span>
				<ChevronDown size={19} aria-hidden="true" />
			</button>
			{#if open}
				{#if told.lines.length > 0}
					<ul>
						{#each told.lines as { label, before, after }, index (index)}
							<li>
								{m.audit_line({ field: label })}
								{#if before !== null}<bdi>{before}</bdi> →{/if}
								<bdi>{after}</bdi>
							</li>
						{/each}
					</ul>
				{/if}
				{#if told.link}
					<!-- A fixed app path: there is nothing to resolve against a base. -->
					<!-- eslint-disable-next-line svelte/no-navigation-without-resolve -->
					<a href={told.link.href}>{told.link.label}</a>
				{/if}
			{/if}
		{:else}
			<p>{told.sentence}</p>
		{/if}
	</div>
</li>

<style>
	li {
		list-style: none;
	}
	.entry {
		display: grid;
		grid-template-columns: max-content minmax(0, 1fr);
		column-gap: 0.75rem;
		border-bottom: 1px solid var(--line);
	}
	.what {
		min-width: 0;
		overflow-wrap: anywhere;
	}
	time {
		/* As wide as "12:59 PM", so that the sentences line up. */
		min-width: 4.75rem;
		padding-block: 0.625rem;
		color: var(--mute);
		font-variant-numeric: tabular-nums;
	}
	p,
	button {
		min-height: 2.75rem;
		padding: 0.625rem 0;
	}
	button {
		display: flex;
		align-items: flex-start;
		justify-content: space-between;
		gap: 0.5rem;
		/* The highlight goes a little past the text, which stays in line. */
		width: calc(100% + 1rem);
		margin-inline: -0.5rem;
		padding-inline: 0.5rem;
		border: 0;
		border-radius: var(--radius);
		background: none;
		text-align: left;
		cursor: pointer;
	}
	button :global(svg) {
		flex: none;
		color: var(--mute);
	}
	button[aria-expanded='true'] :global(svg) {
		rotate: 180deg;
	}
	@media (hover: hover) {
		button:hover {
			background: var(--sel);
		}
	}
	ul {
		margin: 0;
		padding: 0 0 0.625rem;
		color: var(--mute);
		font-size: var(--small);
	}
	a {
		display: inline-flex;
		align-items: center;
		min-height: 2.75rem;
		color: inherit;
		text-underline-offset: 0.2em;
	}
</style>

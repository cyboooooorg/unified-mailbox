<script lang="ts">
	import ChevronRight from '@lucide/svelte/icons/chevron-right';
	import { goto } from '$app/navigation';
	import { m } from '#lib/paraglide/messages.js';
	import type { components } from '../api/schema';
	import { withoutBidi } from '../i18n/bidi';
	import { formatNumber } from '../i18n/format';
	import { locale } from '../i18n/locale.svelte';
	import { defaultDescription, tagName } from '../inbox/names';
	import type { Loaded } from '../status/sync';
	import { Button, ErrorMessage } from '../ui';
	import Section from './Section.svelte';

	type Tag = components['schemas']['TagDto'];

	let { tags }: { tags: Loaded<Tag[]> } = $props();

	const mails = (count: number) =>
		count === 1 ? m.tags_mails_one() : m.tags_mails({ count: formatNumber(count, locale.current) });

	/**
	 * Opens the page of a tag, after marking this entry of the history with the
	 * section: Back, which that page also uses to leave, then shows it again.
	 * Fixed app paths: there is nothing to resolve against a base.
	 */
	async function open(path: string) {
		// eslint-disable-next-line svelte/no-navigation-without-resolve
		await goto('/settings#tags', { shallow: true, replace: true });
		// eslint-disable-next-line svelte/no-navigation-without-resolve
		await goto(path);
	}

	function follow(event: MouseEvent, path: string) {
		// A new tab or window stays the browser's own doing.
		if (event.metaKey || event.ctrlKey || event.shiftKey || event.altKey) return;
		event.preventDefault();
		void open(path);
	}
</script>

<!-- The page of a tag comes back here. -->
<div id="tags">
	<Section title={m.tags_title()}>
		<p class="intro">{m.tags_intro()}</p>
		{#if tags.failed}
			<ErrorMessage alert={false}>{m.status_unreachable()}</ErrorMessage>
		{:else if !tags.data}
			<p>{m.status_loading()}</p>
		{/if}
		{#if tags.data}
			<ul>
				{#each tags.data as tag (tag.key)}
					<li>
						<!-- eslint-disable svelte/no-navigation-without-resolve -->
						<a
							href="/settings/tag?key={tag.key}"
							onclick={(event) => follow(event, `/settings/tag?key=${tag.key}`)}
						>
							<span class="dot" style:--tag={tag.color} aria-hidden="true"></span>
							<strong><bdi>{withoutBidi(tagName(tag.key, [tag]))}</bdi></strong>
							<span class="count">{mails(tag.mail_count)}</span>
							<ChevronRight size={19} aria-hidden="true" />
							<span class="description">
								<bdi>{withoutBidi(tag.description ?? defaultDescription(tag.key))}</bdi>
							</span>
						</a>
						<!-- eslint-enable svelte/no-navigation-without-resolve -->
					</li>
				{/each}
			</ul>
			<div class="new"><Button onclick={() => open('/settings/tag')}>{m.tags_new()}</Button></div>
		{/if}
	</Section>
</div>

<style>
	.intro,
	.count,
	.description {
		color: var(--mute);
	}
	ul {
		margin: 0;
		padding: 0;
		list-style: none;
	}
	li + li {
		border-top: 1px solid var(--line);
	}
	a {
		display: grid;
		grid-template-columns: auto minmax(0, 1fr) auto auto;
		gap: 0.125rem 0.625rem;
		align-items: center;
		min-height: var(--control);
		padding: var(--row-y) 0;
		color: inherit;
		text-decoration: none;
		overflow-wrap: anywhere;
	}
	@media (hover: hover) {
		a:hover {
			background: var(--sel);
		}
	}
	.dot {
		width: 0.625rem;
		height: 0.625rem;
		border-radius: 50%;
		background: var(--tag);
		forced-color-adjust: none;
	}
	.count {
		font-size: var(--small);
		white-space: nowrap;
	}
	.description {
		display: -webkit-box;
		grid-column: 2 / -1;
		overflow: hidden;
		-webkit-box-orient: vertical;
		-webkit-line-clamp: 2;
		line-clamp: 2;
	}
	.new {
		display: grid;
		justify-items: start;
	}
	/* A thumb reaches it anywhere. */
	@media (max-width: 599.98px) {
		.new {
			justify-items: stretch;
		}
	}
</style>

<!-- Every link of the mail with its real address, to read and copy: none opens. -->
<script lang="ts">
	import { m } from '#lib/paraglide/messages.js';
	import { formatNumber } from '../i18n/format';
	import { locale } from '../i18n/locale.svelte';
	import { Button, messages, Panel } from '../ui';
	import { copy } from './copy';
	import type { View } from './reader.svelte';

	interface Props {
		links: View['links'];
		open: boolean;
		/** The address clicked in the mail. */
		at: string | null;
	}

	let { links, open = $bindable(), at }: Props = $props();

	/** A clicked address the list does not hold: it shows apart, at the top. */
	const other = $derived(at !== null && !links.some(({ url }) => url === at) ? at : null);
	const count = $derived(links.length || (other === null ? 0 : 1));

	async function take(url: string, from: HTMLElement) {
		messages.show((await copy(url, from)) ? m.reader_copied() : m.reader_copy_failed());
	}

	/** Shows the link that was clicked, once the panel has taken the focus. */
	const show = (url: string) => (item: HTMLElement) => {
		if (url !== at) return;
		const later = setTimeout(() => {
			item.scrollIntoView({ block: 'nearest' });
			item.querySelector('button')?.focus();
		}, 50);
		return () => clearTimeout(later);
	};
</script>

{#snippet link(text: string | null, url: string)}
	<div class="link">
		{#if text !== null}<p class="text"><bdi>{text || m.reader_no_link_text()}</bdi></p>{/if}
		<p class="url"><bdi>{url}</bdi></p>
	</div>
	<Button
		compact
		aria-label={m.reader_copy_address({ url })}
		onclick={(event: MouseEvent) => void take(url, event.currentTarget as HTMLElement)}
	>
		{m.reader_copy()}
	</Button>
{/snippet}

<Panel label={m.reader_links({ count: formatNumber(count, locale.current) })} compact bind:open>
	{#if other !== null}
		<p class="clicked">{m.reader_link_clicked()}</p>
		<div class="row at" {@attach show(other)}>{@render link(null, other)}</div>
	{/if}
	<ul>
		{#each links as { text, url }, index (index)}
			<li class="row" class:at={url === at} {@attach show(url)}>{@render link(text, url)}</li>
		{/each}
	</ul>
</Panel>

<style>
	ul {
		margin: 0;
		padding: 0;
		list-style: none;
	}
	.row {
		display: flex;
		align-items: center;
		gap: 0.75rem;
		padding: 0.5rem;
		margin-inline: -0.5rem;
		border-bottom: 1px solid var(--line);
	}
	li:last-child {
		border-bottom: 0;
	}
	.link {
		flex: 1;
		min-width: 0;
		overflow-wrap: anywhere;
	}
	.clicked {
		font-weight: 650;
	}
	.text {
		font-weight: 650;
	}
	.url {
		color: var(--mute);
		font-size: var(--small);
		user-select: all;
	}
	.at {
		background: var(--sel);
	}
</style>

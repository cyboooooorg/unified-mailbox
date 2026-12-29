<!-- What is known of a mail, always in the same order. -->
<script lang="ts">
	import BadgeCheck from '@lucide/svelte/icons/badge-check';
	import CircleQuestionMark from '@lucide/svelte/icons/circle-question-mark';
	import { m } from '#lib/paraglide/messages.js';
	import type { components } from '../api/schema';
	import { withoutBidi } from '../i18n/bidi';
	import { formatDateTime } from '../i18n/format';
	import { locale } from '../i18n/locale.svelte';
	import Recipients from '../i18n/Recipients.svelte';
	import { tagName } from '../inbox/names';
	import { Tag } from '../ui';
	import type { Facts } from './reader.svelte';

	interface Props {
		facts: Facts;
		/** The address of its account; `null` while the accounts are not loaded. */
		account: string | null;
		tags: components['schemas']['TagDto'][];
	}

	let { facts, account, tags }: Props = $props();

	const address = $derived(withoutBidi(facts.sender));
	const name = $derived(withoutBidi(facts.sender_name));
	const received = $derived(formatDateTime(facts.received_at, locale.current));
	const tag = $derived(tags.find((one) => one.key === facts.tag));
	/** A mail the user sent is never sorted: nothing to say about it. */
	const filed = $derived(!(facts.sent && !facts.sorted && !facts.tag));
</script>

<dl>
	{#if facts.sent}
		<div>
			<dt>{m.reader_to()}</dt>
			<dd><Recipients list={facts.recipients} /></dd>
		</div>
	{:else}
		<div>
			<dt>{m.reader_from()}</dt>
			<dd>
				<span class="who">
					{#if name && address}
						<strong><bdi>{name}</bdi></strong> &lt;<bdi>{address}</bdi>&gt;
					{:else if name}
						<strong><bdi>{name}</bdi></strong> {m.reader_no_address()}
					{:else}
						<bdi>{address || m.mail_no_sender()}</bdi>
					{/if}
				</span>
				<span class="check">
					{#if facts.authenticated}
						<BadgeCheck size={15} aria-hidden="true" />{m.reader_verified()}
					{:else}
						<CircleQuestionMark size={15} aria-hidden="true" />{m.reader_unverified()}
					{/if}
				</span>
			</dd>
		</div>
	{/if}
	<div>
		<dt>{m.reader_received()}</dt>
		<dd>
			<time datetime={facts.received_at}>{received}</time>{account ? ` · ${account}` : ''}
		</dd>
	</div>
	{#if filed}
		<div>
			<dt>{m.reader_filed()}</dt>
			<dd>
				{#if facts.tag}
					<Tag name={tagName(facts.tag, tags)} color={tag?.color ?? 'var(--mute)'} />
				{:else}
					{facts.sorted ? m.filters_untagged() : m.mail_unsorted()}
				{/if}
			</dd>
		</div>
	{/if}
	{#if facts.sorted && facts.reason}
		<div>
			<dt>{m.reader_why()}</dt>
			<dd><bdi>{facts.reason}</bdi></dd>
		</div>
	{/if}
	{#if facts.sorted && facts.summary}
		<div>
			<dt>{m.reader_summary()}</dt>
			<dd><bdi>{facts.summary}</bdi></dd>
		</div>
	{/if}
	{#if facts.locked}
		<div>
			<dt>{m.reader_lock()}</dt>
			<dd>{m.reader_lock_text()}</dd>
		</div>
	{/if}
	{#if facts.muted}
		<div>
			<dt>{m.reader_conversation()}</dt>
			<dd>{m.reader_muted_text()}</dd>
		</div>
	{/if}
</dl>

<style>
	dl {
		margin: 0;
		border-top: 1px solid var(--line);
	}
	div {
		display: grid;
		grid-template-columns: 8rem minmax(0, 1fr);
		gap: 0 0.75rem;
		padding: 0.4375rem 0;
		border-bottom: 1px solid var(--line);
	}
	dt {
		color: var(--mute);
		overflow-wrap: anywhere;
	}
	dd {
		margin: 0;
		overflow-wrap: anywhere;
	}
	dd :global(span) {
		font-size: inherit;
	}
	.check {
		display: flex;
		align-items: center;
		gap: 0.3125rem;
		color: var(--mute);
	}
	@media (max-width: 599.98px) {
		div {
			grid-template-columns: minmax(0, 1fr);
		}
		dt {
			font-size: var(--small);
		}
	}
</style>

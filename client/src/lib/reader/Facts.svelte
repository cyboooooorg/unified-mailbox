<!-- What is known of a mail, always in the same order. -->
<script lang="ts">
	import BadgeCheck from '@lucide/svelte/icons/badge-check';
	import CircleQuestionMark from '@lucide/svelte/icons/circle-question-mark';
	import { m } from '#lib/paraglide/messages.js';
	import type { components } from '../api/schema';
	import { withoutBidi } from '../i18n/bidi';
	import { formatDateTime, formatNumber } from '../i18n/format';
	import { locale } from '../i18n/locale.svelte';
	import Recipients from '../i18n/Recipients.svelte';
	import { tagName } from '../inbox/names';
	import { mayCorrect } from '../moves/corrections';
	import { followUpOf, settleLabel } from '../moves/follow-up';
	import { Button, Tag } from '../ui';
	import type { Facts } from './reader.svelte';
	import { keepStill } from './still';
	import TagMenu from './TagMenu.svelte';

	interface Props {
		facts: Facts;
		/** The address of its account; `null` while the accounts are not loaded. */
		account: string | null;
		/** Empty while they are not loaded. */
		tags: components['schemas']['TagDto'][];
		/** The list of tags is open. */
		tagOpen: boolean;
		ontag: (tag: string) => void;
		onsettle: () => void;
		/** How many mails its conversation has; 0 when it is alone, or before it is known. */
		conversation: number;
		/** Leads to them. */
		onconversation: () => void;
	}

	let {
		facts,
		account,
		tags,
		tagOpen = $bindable(),
		ontag,
		onsettle,
		conversation,
		onconversation
	}: Props = $props();

	// Its line comes after the mail, which must not move under the eyes.
	let end = $state<HTMLElement>();
	$effect.pre(() => {
		void conversation;
		if (end) void keepStill(end);
	});

	const address = $derived(withoutBidi(facts.sender));
	const name = $derived(withoutBidi(facts.sender_name));
	const received = $derived(formatDateTime(facts.received_at, locale.current));
	const tag = $derived(tags.find((one) => one.key === facts.tag));
	/** A mail the user sent is never sorted: nothing to say about it. */
	const filed = $derived(!(facts.sent && !facts.sorted && !facts.tag));
	const filedName = $derived.by(() => {
		if (facts.tag) return tagName(facts.tag, tags);
		return facts.sorted ? m.filters_untagged() : m.mail_unsorted();
	});
	const followUp = $derived(followUpOf(facts));
	const corrected = $derived.by(() => {
		const first = facts.corrected;
		// A tag just chosen may be the first one, which ends the correction.
		if (!first || first.from === facts.tag) return null;
		if (first.from === null) return m.reader_corrected_none();
		const deleted = tags.length > 0 && !tags.some((one) => one.key === first.from);
		const tag = deleted ? m.reader_deleted_tag() : tagName(first.from, tags);
		return first.by_claude ? m.reader_corrected_claude({ tag }) : m.reader_corrected({ tag });
	});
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
	{#if followUp}
		<div>
			<dt>{m.reader_reply()}</dt>
			<dd class="with-button">
				<span>{followUp === 'to_reply' ? m.reader_to_reply() : m.reader_waiting()}</span>
				<Button compact onclick={onsettle}>{settleLabel([facts])}</Button>
			</dd>
		</div>
	{/if}
	{#if filed}
		<div>
			<dt>{m.reader_filed()}</dt>
			<dd>
				{#if mayCorrect(facts) && tags.length > 0}
					<TagMenu tag={facts.tag} name={filedName} {tags} bind:open={tagOpen} onselect={ontag} />
				{:else if facts.tag}
					<Tag name={filedName} color={tag?.color ?? 'var(--mute)'} />
				{:else}
					{filedName}
				{/if}
				{#if corrected}<p class="corrected">{corrected}</p>{/if}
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
	{#if facts.spam_confirmed}
		<div>
			<dt>{m.reader_spam()}</dt>
			<dd>{m.reader_spam_confirmed()}</dd>
		</div>
	{/if}
	{#if facts.locked}
		<div>
			<dt>{m.reader_lock()}</dt>
			<dd>{m.reader_lock_text()}</dd>
		</div>
	{/if}
	{#if facts.muted || conversation > 0}
		<div>
			<dt>{m.reader_conversation()}</dt>
			<dd class="with-button">
				{#if facts.muted}<span>{m.reader_muted_text()}</span>{/if}
				{#if conversation > 0}
					<Button compact onclick={onconversation}>
						{m.conversation_see({ count: formatNumber(conversation, locale.current) })}
					</Button>
				{/if}
			</dd>
		</div>
	{/if}
	{#if facts.left_out}
		<div>
			<dt>{m.reader_statistics()}</dt>
			<dd>{m.reader_left_out()}</dd>
		</div>
	{/if}
</dl>
<div class="end" bind:this={end}></div>

<style>
	dl {
		margin: 0;
		border-top: 1px solid var(--line);
	}
	div {
		display: grid;
		grid-template-columns: 8rem minmax(0, 1fr);
		/* The label on the line of the text, in a button too. */
		align-items: baseline;
		gap: 0 0.75rem;
		padding: 0.375rem 0;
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
	.with-button {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: 0.375rem 0.75rem;
	}
	/* Marks the place of what follows, and takes none of the space between two blocks. */
	.end {
		display: block;
		margin-top: -0.875rem;
		padding: 0;
		border: 0;
	}
	.check {
		display: flex;
		align-items: center;
		gap: 0.25rem;
		color: var(--mute);
	}
	.corrected {
		margin: 0.25rem 0 0;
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

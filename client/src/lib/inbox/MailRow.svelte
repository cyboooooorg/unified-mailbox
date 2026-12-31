<!-- What a mail shows in the list. The text of a mail is never rendered as HTML. -->
<script lang="ts">
	import Reply from '@lucide/svelte/icons/reply';
	import BellOff from '@lucide/svelte/icons/bell-off';
	import Hourglass from '@lucide/svelte/icons/hourglass';
	import Lock from '@lucide/svelte/icons/lock';
	import TriangleAlert from '@lucide/svelte/icons/triangle-alert';
	import Unlink from '@lucide/svelte/icons/unlink';
	import type { components } from '../api/schema';
	import { withoutBidi } from '../i18n/bidi';
	import { formatDateTime, formatNumber } from '../i18n/format';
	import { locale } from '../i18n/locale.svelte';
	import Recipients from '../i18n/Recipients.svelte';
	import { m } from '#lib/paraglide/messages.js';
	import { followUpOf } from '../moves/follow-up';
	import { Tag } from '../ui';
	import { isUnread, type Conversation, type Mail } from './list.svelte';
	import { PLACE_NAMES, tagName } from './names';
	import type { Place } from './filters';
	import { formatMailTime } from './time';

	interface Props {
		/** Newest first: the row shows the first one, and what any of them needs. */
		mails: Mail[];
		/** Of the whole conversation, when the list is grouped. */
		conversation?: Conversation;
		tags: components['schemas']['TagDto'][];
		now: Date;
		/** The id of the first line, which names the mail with `<nameId>-subject`. */
		nameId: string;
		/** Moved from here: the row says where it is now. */
		moved?: boolean;
	}

	let { mails, conversation, tags, now, nameId, moved = false }: Props = $props();

	const mail = $derived(mails[0]);
	const unread = $derived(mails.some(isUnread));
	/** Several mails: who wrote them, the user last. */
	const people = $derived(
		conversation && conversation.count > 1
			? [
					...conversation.participants.map((name) => withoutBidi(name) || m.mail_no_sender()),
					...(conversation.user_wrote ? [m.conversation_you()] : [])
				]
			: []
	);

	const who = $derived(
		withoutBidi(mail.sender_name) || withoutBidi(mail.sender) || m.mail_no_sender()
	);
	/** What the message says around the names, which are markup of their own. */
	const to = $derived(m.mail_to({ names: '\u0000' }).split('\u0000'));
	const tag = $derived(tags.find((one) => one.key === mail.tag));
	const followUp = $derived(mails.map(followUpOf).reduce((found, state) => found ?? state, null));
	const text = $derived(mail.summary || mail.preview);
</script>

<div class="mail" class:unread>
	<div class="line" id={nameId}>
		{#if unread}<span class="hidden">{m.mail_unread()}</span>{/if}
		{#if people.length > 0}
			<span class="who">
				{#each people as name, index (index)}{index > 0 ? ', ' : ''}<bdi>{name}</bdi>{/each}
			</span>
		{:else if mail.sent}
			<span class="who">{to[0]}<Recipients list={mail.recipients} />{to[1]}</span>
		{:else}
			<bdi class="who">{who}</bdi>
		{/if}
		{#if conversation && conversation.count > 1}
			<span class="count" aria-hidden="true">
				{formatNumber(conversation.count, locale.current)}
			</span>
			<span class="hidden">
				{m.mail_conversation({ count: formatNumber(conversation.count, locale.current) })}
			</span>
		{/if}
		{#if followUp === 'to_reply'}
			<span class="icon"><Reply size={15} aria-hidden="true" /></span>
			<span class="hidden">{m.filters_to_reply()}</span>
		{:else if followUp === 'waiting'}
			<span class="icon"><Hourglass size={15} aria-hidden="true" /></span>
			<span class="hidden">{m.filters_waiting()}</span>
		{/if}
		{#if mails.some((one) => one.locked)}
			<span class="icon"><Lock size={15} aria-hidden="true" /></span>
			<span class="hidden">{m.mail_locked()}</span>
		{/if}
		{#if mails.some((one) => one.muted)}
			<span class="icon"><BellOff size={15} aria-hidden="true" /></span>
			<span class="hidden">{m.mail_muted()}</span>
		{/if}
		<time datetime={mail.received_at} title={formatDateTime(mail.received_at, locale.current)}>
			{formatMailTime(mail.received_at, now, locale.current)}
		</time>
	</div>
	<div class="line wraps">
		<bdi class="subject" id="{nameId}-subject">{mail.subject || m.mail_no_subject()}</bdi>
		<span class="marks">
			{#if moved && Object.hasOwn(PLACE_NAMES, mail.location)}
				<span class="mark strong">
					{m.mail_moved_to({ place: PLACE_NAMES[mail.location as Place]() })}
				</span>
			{/if}
			{#if mail.gone}
				<span class="mark" title={m.mail_gone()}>
					<Unlink size={15} aria-hidden="true" />{m.mail_gone_short()}
				</span>
			{/if}
			{#if mails.some((one) => one.is_phishing)}
				<span class="mark strong danger">
					<TriangleAlert size={15} aria-hidden="true" />{m.mail_phishing()}
				</span>
			{:else if mail.tag}
				<Tag name={tagName(mail.tag, tags)} color={tag?.color ?? 'var(--mute)'} />
			{:else if !mail.sent && !mail.sorted && !mail.muted}
				<span class="mark">{m.mail_unsorted()}</span>
			{/if}
		</span>
	</div>
	{#if text}<p><bdi>{text}</bdi></p>{/if}
</div>

<style>
	.mail {
		min-width: 0;
	}
	.line {
		display: flex;
		align-items: baseline;
		gap: 0.5rem;
	}
	.who,
	.subject {
		flex: 1;
		min-width: 0;
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
	}
	/* With large text, the marks go under the subject rather than out of the row. */
	.wraps {
		flex-wrap: wrap;
		row-gap: 0;
	}
	.wraps .subject {
		flex-basis: 8rem;
	}
	.unread .who,
	.unread .subject {
		font-weight: 700;
	}
	time,
	.count,
	.marks,
	.mark {
		flex: none;
		color: var(--mute);
		font-size: var(--small);
	}
	.count {
		padding: 0 0.375rem;
		border: 1px solid var(--line);
		border-radius: var(--radius);
	}
	.icon {
		align-self: center;
		flex: none;
		height: 0.9375rem;
		color: var(--mute);
	}
	.marks {
		display: flex;
		gap: 0.625rem;
		max-width: 100%;
		overflow: hidden;
	}
	.marks :global(span) {
		min-width: 0;
	}
	.mark {
		display: inline-flex;
		align-items: center;
		gap: 0.25rem;
	}
	.strong {
		color: var(--ink);
		font-weight: 600;
	}
	.danger {
		color: var(--danger);
	}
	p {
		display: -webkit-box;
		overflow: hidden;
		margin-top: 0.125rem;
		color: var(--mute);
		-webkit-box-orient: vertical;
		-webkit-line-clamp: 2;
		line-clamp: 2;
		overflow-wrap: anywhere;
	}
	:global(:root[data-density='compact']) p {
		display: none;
	}
	.hidden {
		position: absolute;
		width: 1px;
		height: 1px;
		overflow: hidden;
		clip-path: inset(50%);
		white-space: nowrap;
	}
</style>

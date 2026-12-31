<!-- The mails of the open one's conversation, below it. Nothing when it is alone. -->
<script lang="ts">
	import { tick } from 'svelte';
	import MessagesSquare from '@lucide/svelte/icons/messages-square';
	import TriangleAlert from '@lucide/svelte/icons/triangle-alert';
	import { m } from '#lib/paraglide/messages.js';
	import { withoutBidi } from '../i18n/bidi';
	import { formatDateTime, formatNumber } from '../i18n/format';
	import { locale } from '../i18n/locale.svelte';
	import { PLACE_NAMES } from '../inbox/names';
	import { formatMailTime } from '../inbox/time';
	import { Button, ErrorMessage } from '../ui';
	import type { Conversation, ConversationState } from './conversation.svelte';

	interface Props {
		conversation: ConversationState;
		onopen: (id: number) => void;
		/** A new try found that the mail is alone: the button left with the focus, and nothing took its place. */
		onalone: () => void;
	}

	let { conversation, onopen, onalone }: Props = $props();

	type Mail = Conversation['mails'][number];

	const mails = $derived(conversation.mails);
	const now = $derived.by(() => {
		void mails;
		return new Date();
	});

	const who = (mail: Mail) =>
		mail.sent
			? m.conversation_you()
			: withoutBidi(mail.sender_name) || withoutBidi(mail.sender) || m.mail_no_sender();

	/** Where it is, when it is not where one expects it. */
	function place(mail: Mail): string | null {
		if (mail.location === 'folder') return withoutBidi(mail.folder_path);
		if (mail.location === 'inbox' || (mail.sent && mail.location === 'sent')) return null;
		return PLACE_NAMES[mail.location]();
	}

	let heading = $state<HTMLElement>();

	/** Leads to the mails, from the top of the open one. */
	export function show() {
		heading?.scrollIntoView();
		heading?.focus({ preventScroll: true });
	}

	async function retry() {
		await conversation.retry();
		await tick();
		// The button left with the focus.
		if (document.activeElement !== document.body) return;
		if (heading) heading.focus({ preventScroll: true });
		else onalone();
	}
</script>

{#snippet content(mail: Mail)}
	{@const where = place(mail)}
	{@const text = mail.summary || mail.preview}
	<span class="line">
		<bdi class="who">{who(mail)}</bdi>
		{#if mail.id === conversation.mail}<span class="mark">{m.conversation_open()}</span>{/if}
		{#if mail.is_phishing}
			<span class="mark danger">
				<TriangleAlert size={15} aria-hidden="true" />{m.mail_phishing()}
			</span>
		{/if}
		{#if mail.gone}<span class="mark">{m.mail_gone_short()}</span>{/if}
		{#if where}<bdi class="mark">{where}</bdi>{/if}
		<time datetime={mail.received_at} title={formatDateTime(mail.received_at, locale.current)}>
			{formatMailTime(mail.received_at, now, locale.current)}
		</time>
	</span>
	{#if text}<bdi class="text">{text}</bdi>{/if}
{/snippet}

{#if conversation.failed}
	<div class="failed">
		<ErrorMessage>{m.conversation_failed()}</ErrorMessage>
		<Button compact aria-disabled={conversation.retrying} onclick={retry}>
			{conversation.retrying ? m.conversation_loading() : m.inbox_retry()}
		</Button>
	</div>
{:else if mails.length > 0}
	<div class="conversation">
		<h2 id="conversation" tabindex="-1" bind:this={heading}>
			<MessagesSquare size={19} aria-hidden="true" />
			{m.conversation_title({ count: formatNumber(conversation.total, locale.current) })}
		</h2>
		{#if conversation.total > mails.length}
			<p class="quiet">
				{m.conversation_newest({ count: formatNumber(mails.length, locale.current) })}
			</p>
		{/if}
		<!-- `list`: without its bullets, Safari no longer says that it is one. -->
		<ol role="list" aria-labelledby="conversation">
			{#each mails as mail (mail.id)}
				<li>
					{#if mail.id === conversation.mail}
						<div class="mail open" aria-current="true">{@render content(mail)}</div>
					{:else}
						<button type="button" class="mail" onclick={() => onopen(mail.id)}>
							{@render content(mail)}
						</button>
					{/if}
				</li>
			{/each}
		</ol>
	</div>
{/if}

<style>
	h2 {
		display: flex;
		align-items: center;
		gap: 0.375rem;
		font-size: 1rem;
		/* Below the bar, and the tools of the mail, which stay in sight. */
		scroll-margin-top: calc(2 * var(--control) + 2rem);
		/* It takes the focus so that a screen reader goes on from here, and is not a control. */
		outline: none;
	}
	h2 > :global(svg),
	.mark > :global(svg) {
		flex: none;
	}
	ol {
		margin: 0.375rem 0 0;
		padding: 0;
		border-top: 1px solid var(--line);
		list-style: none;
	}
	li {
		border-bottom: 1px solid var(--line);
	}
	.mail {
		display: block;
		box-sizing: border-box;
		width: 100%;
		min-height: var(--control);
		padding: 0.625rem 0.5rem;
		border: 0;
		background: none;
		color: inherit;
		font: inherit;
		text-align: start;
	}
	button {
		cursor: pointer;
	}
	.open {
		box-shadow: inset 3px 0 var(--ink);
	}
	/* With large text, the marks go under the name rather than out of the row. */
	.line {
		display: flex;
		flex-wrap: wrap;
		align-items: baseline;
		gap: 0 0.625rem;
	}
	.who {
		flex: 1 1 8rem;
		min-width: 0;
		overflow: hidden;
		font-weight: 600;
		text-overflow: ellipsis;
		white-space: nowrap;
	}
	.mark,
	time,
	.quiet {
		color: var(--mute);
		font-size: var(--small);
	}
	.mark {
		display: inline-flex;
		align-items: center;
		gap: 0.25rem;
		min-width: 0;
		overflow-wrap: anywhere;
	}
	.danger {
		color: var(--danger);
		font-weight: 600;
	}
	.text {
		display: -webkit-box;
		overflow: hidden;
		margin-top: 0.125rem;
		color: var(--mute);
		-webkit-box-orient: vertical;
		-webkit-line-clamp: 2;
		line-clamp: 2;
		overflow-wrap: anywhere;
	}
	.failed {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: 0.75rem;
	}
	@media (hover: hover) {
		button:hover .who {
			text-decoration: underline;
			text-underline-offset: 0.2em;
		}
	}
</style>

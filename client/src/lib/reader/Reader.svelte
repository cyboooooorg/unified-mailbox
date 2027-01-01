<!-- The open mail, beside the list or in its place. -->
<script lang="ts">
	import { onDestroy, untrack } from 'svelte';
	import ChevronLeft from '@lucide/svelte/icons/chevron-left';
	import MailIcon from '@lucide/svelte/icons/mail';
	import MailOpen from '@lucide/svelte/icons/mail-open';
	import TriangleAlert from '@lucide/svelte/icons/triangle-alert';
	import Unlink from '@lucide/svelte/icons/unlink';
	import { m } from '#lib/paraglide/messages.js';
	import type { components } from '../api/schema';
	import { formatDate, formatNumber } from '../i18n/format';
	import { locale } from '../i18n/locale.svelte';
	import MoveButton from '../moves/MoveButton.svelte';
	import MoveMenu from '../moves/MoveMenu.svelte';
	import { mayCorrect } from '../moves/corrections';
	import type { MoveTarget } from '../moves/moves';
	import { mayTrust } from '../moves/trust';
	import { Button, ErrorMessage, IconButton, messages } from '../ui';
	import { narrow, twoPanes } from '../ui/width.svelte';
	import AttachmentList from './AttachmentList.svelte';
	import type { Attachments } from './attachments.svelte';
	import Conversation from './Conversation.svelte';
	import type { ConversationState } from './conversation.svelte';
	import Facts from './Facts.svelte';
	import LinksPanel from './LinksPanel.svelte';
	import MailFrame from './MailFrame.svelte';
	import { readTimer } from './read-timer';
	import type { Reader } from './reader.svelte';

	interface Props {
		reader: Reader;
		attachments: Attachments;
		conversation: ConversationState;
		/** The opening asks for the focus on the subject. */
		focus: boolean;
		onfocused: () => void;
		/** The address of the mail's account. */
		account: string | null;
		tags: components['schemas']['TagDto'][];
		onclose: () => void;
		/** Read or unread: by the button, or after 1.5 s. */
		onmark: (read: boolean) => void;
		onmove: (to: MoveTarget) => void;
		ontrust: () => void;
		onlock: (locked: boolean) => void;
		onmute: (muted: boolean) => void;
		/** The list of tags is open: by its button, the menu, or the key. */
		tagOpen: boolean;
		ontag: (tag: string) => void;
		onphishing: (phishing: boolean) => void;
		onconfirm: () => void;
		onleaveout: (leftOut: boolean) => void;
		/** Nothing more is expected of the mail. */
		onsettle: () => void;
		/** What happened to the mail is asked for. */
		onhistory: () => void;
		/** Another mail of the conversation is chosen. */
		onopen: (id: number) => void;
		/** A key pressed inside the mail. */
		onkey: (event: KeyboardEvent) => void;
	}

	let {
		reader,
		attachments,
		conversation,
		focus,
		onfocused,
		account,
		tags,
		onclose,
		onmark,
		onmove,
		ontrust,
		onlock,
		onmute,
		tagOpen = $bindable(),
		ontag,
		onphishing,
		onconfirm,
		onleaveout,
		onsettle,
		onhistory,
		onopen,
		onkey
	}: Props = $props();

	const facts = $derived(reader.facts);
	const title = $derived.by(() => {
		if (facts) return facts.subject || m.mail_no_subject();
		if (reader.state === 'missing') return m.reader_unknown();
		return reader.state === 'failed' ? m.reader_not_loaded() : m.reader_loading();
	});
	const loading = $derived(
		reader.state === 'loading' || (reader.state === 'ready' && reader.body === 'loading')
	);
	const unread = $derived(facts?.is_read === false);
	const links = $derived(reader.view?.links ?? []);
	const cut = $derived(reader.body === 'document' ? reader.view?.truncated : facts?.text_truncated);

	const correctable = $derived(facts !== null && mayCorrect({ ...facts, gone: reader.gone }));
	// Its button leaves with the mail, or when it can no longer be corrected.
	$effect(() => {
		if (!correctable) tagOpen = false;
	});

	let heading = $state<HTMLElement>();
	$effect(() => {
		if (!focus || !heading) return;
		heading.focus({ preventScroll: true });
		onfocused();
	});

	let linksOpen = $state(false);
	let linkAt = $state<string | null>(null);
	$effect(() => {
		void reader.id;
		linksOpen = false;
	});
	$effect(() => {
		if (!linksOpen) linkAt = null;
	});

	// Once per opening, from the moment the facts show: marking it unread then holds.
	let armed: number | null = null;
	let cancel: (() => void) | undefined;
	$effect(() => {
		const id = reader.id;
		const shown = reader.facts;
		const gone = reader.gone;
		untrack(() => {
			if (id !== armed) {
				cancel?.();
				cancel = undefined;
				armed = null;
			}
			if (!shown || shown.id !== id) return;
			if (armed === null) {
				armed = id;
				if (shown.is_read === false && !gone && shown.location !== 'trash') {
					cancel = readTimer(() => {
						cancel = undefined;
						if (reader.facts?.is_read === false && !reader.gone) onmark(true);
					});
				}
			} else if (shown.is_read !== false) {
				// Marked by hand, or elsewhere.
				cancel?.();
				cancel = undefined;
			}
		});
	});
	onDestroy(() => cancel?.());

	$effect(() => {
		const id = reader.id;
		const may = facts && !reader.gone ? reader.formatted : null;
		untrack(() => attachments.follow(id, may));
	});
	onDestroy(() => attachments.follow(null, null));

	// After the facts: it never delays the mail.
	$effect(() => {
		const id = facts ? reader.id : null;
		untrack(() => conversation.follow(id));
	});
	onDestroy(() => conversation.follow(null));
	let thread = $state<{ show(): void }>();

	async function loadImages() {
		if (!(await reader.loadImages())) messages.show(m.reader_images_failed());
	}
</script>

{#snippet actions()}
	{#if facts}
		{@const mails = [{ ...facts, gone: reader.gone }]}
		<MoveButton to="archive" {mails} {onmove} />
		<IconButton
			label={unread ? m.inbox_mark_read() : m.inbox_mark_unread()}
			icon={unread ? MailOpen : MailIcon}
			disabled={reader.gone}
			onclick={() => onmark(unread)}
		/>
		<MoveButton to="trash" {mails} {onmove} />
		<MoveMenu
			{mails}
			{onmove}
			ontrust={reader.facts && mayTrust(reader.facts) ? ontrust : null}
			{onlock}
			{onmute}
			ontag={() => (tagOpen = tags.length > 0)}
			{onphishing}
			{onconfirm}
			{onleaveout}
			{onsettle}
			{onhistory}
		/>
	{/if}
{/snippet}

<section aria-labelledby="open-subject">
	<!-- There before the facts too: the title must not move when they come. -->
	<div class="bar">
		{#if !twoPanes.current}
			<Button compact onclick={onclose}>
				<span class="icon"><ChevronLeft size={19} aria-hidden="true" />{m.reader_back()}</span>
			</Button>
		{/if}
		{#if !narrow.current}
			<div class="actions">{@render actions()}</div>
		{/if}
	</div>

	<p class="hidden" role="status">{loading ? m.reader_loading() : ''}</p>
	<h1 id="open-subject" tabindex="-1" bind:this={heading}><bdi>{title}</bdi></h1>

	{#if reader.state === 'missing'}
		<div><Button onclick={onclose}>{m.reader_to_list()}</Button></div>
	{:else if reader.state === 'failed'}
		<ErrorMessage>{m.reader_facts_failed()}</ErrorMessage>
		<div><Button onclick={() => reader.retry()}>{m.inbox_retry()}</Button></div>
	{:else if facts}
		{#if facts.is_phishing}
			<div class="warning" role="note">
				<TriangleAlert size={19} aria-hidden="true" />
				<div>
					<p><strong>{m.reader_phishing_title()}</strong> {m.reader_phishing_text()}</p>
					{#if correctable}
						<Button compact onclick={() => onphishing(false)}>{m.correct_clear_phishing()}</Button>
					{/if}
				</div>
			</div>
		{/if}
		{#if reader.gone}
			<p class="note" role="note">
				<Unlink size={19} aria-hidden="true" />
				<span>
					{facts.gone_since
						? m.reader_gone_since({ date: formatDate(facts.gone_since, locale.current) })
						: m.reader_gone()}
				</span>
			</p>
		{/if}
		<Facts
			facts={{ ...facts, gone: reader.gone }}
			{account}
			{tags}
			bind:tagOpen
			{ontag}
			{onsettle}
			conversation={conversation.total}
			onconversation={() => thread?.show()}
		/>
		<AttachmentList {attachments} shownImages={reader.shownImages} />

		{#if reader.images === 'blocked' || links.length > 0 || linkAt !== null || (reader.view?.document && !reader.notice)}
			<div class="tools">
				{#if reader.images === 'blocked'}
					<Button compact disabled={reader.loadingImages} onclick={loadImages}>
						{m.reader_load_images({
							count: formatNumber(reader.view!.remote_images, locale.current)
						})}
					</Button>
				{/if}
				{#if links.length > 0 || linkAt !== null}
					<LinksPanel {links} bind:open={linksOpen} at={linkAt} />
				{/if}
				{#if reader.view?.document && !reader.notice}
					<Button compact onclick={() => reader.togglePlain()}>
						{reader.plain ? m.reader_formatted() : m.reader_plain()}
					</Button>
				{/if}
			</div>
		{/if}

		{#if reader.notice === 'refused'}
			<p class="note">{m.error_formatted_view_refused()}</p>
		{:else if reader.notice === 'failed'}
			<ErrorMessage>{m.reader_html_failed()}</ErrorMessage>
			<div><Button onclick={() => reader.retry()}>{m.inbox_retry()}</Button></div>
		{/if}
		{#if cut && reader.body !== 'loading'}
			<p class="note">{m.reader_cut()}</p>
		{/if}

		{#if reader.source !== null}
			<div>
				<MailFrame
					source={reader.source}
					title={m.reader_frame_title()}
					{onkey}
					onfail={() => reader.documentFailed()}
					onlink={(url: string) => {
						linkAt = url;
						linksOpen = true;
					}}
				/>
			</div>
		{:else if reader.body === 'loading'}
			<p class="quiet">{m.reader_loading()}</p>
		{:else if reader.body === 'text'}
			<p class="text">{facts.text}</p>
		{:else}
			<p class="quiet">{m.reader_no_text()}</p>
		{/if}

		<Conversation bind:this={thread} {conversation} {onopen} onalone={() => heading?.focus()} />
	{/if}

	{#if narrow.current && facts}
		<div class="bottom">{@render actions()}</div>
	{/if}
</section>

<style>
	section {
		display: flex;
		flex-direction: column;
		gap: 0.875rem;
		width: 100%;
		max-width: 48rem;
		margin-inline: auto;
	}
	.bar {
		position: sticky;
		z-index: 4;
		top: 0;
		display: flex;
		align-items: center;
		gap: 0.375rem;
		padding-block: 0.5rem;
		border-bottom: 1px solid var(--line);
		background: var(--bg);
	}
	.actions {
		display: flex;
		margin-left: auto;
	}
	.icon {
		display: flex;
		align-items: center;
		gap: 0.25rem;
	}
	h1 {
		overflow-wrap: anywhere;
		/* It takes the focus so that a screen reader starts here, and is not a control. */
		outline: none;
	}
	.warning,
	.note {
		display: flex;
		gap: 0.625rem;
	}
	.warning {
		padding: 0.75rem;
		border: 2px solid var(--danger);
		border-radius: var(--radius);
	}
	.warning > :global(svg),
	.note > :global(svg) {
		flex: none;
	}
	.warning > div {
		display: grid;
		justify-items: start;
		gap: 0.75rem;
	}
	.warning > :global(svg) {
		color: var(--danger);
	}
	.note,
	.quiet {
		color: var(--mute);
	}
	/* Stays in sight: a link clicked far down the mail opens its panel from here. */
	.tools {
		display: flex;
		flex-wrap: wrap;
		gap: 0.5rem;
		background: var(--bg);
	}
	.text {
		white-space: pre-wrap;
		overflow-wrap: anywhere;
	}
	.hidden {
		position: absolute;
		width: 1px;
		height: 1px;
		overflow: hidden;
		clip-path: inset(50%);
		white-space: nowrap;
	}
	@media (min-width: 600px) {
		/* As tall without its buttons. */
		.bar {
			min-height: calc(var(--control) + 1rem + 1px);
		}
		.tools {
			position: sticky;
			z-index: 3;
			top: calc(var(--control) + 1rem + 1px);
			padding-block: 0.25rem;
		}
	}
	@media (min-width: 900px) {
		section {
			margin-inline: 0;
		}
	}
	@media (max-width: 599.98px) {
		/* The window's height, less the strip above the page, so that the actions stay at its bottom under a short mail. */
		section {
			flex: 1;
			min-height: calc(100vh - env(safe-area-inset-top) - var(--top-strip, 0px));
			min-height: calc(100dvh - env(safe-area-inset-top) - var(--top-strip, 0px));
		}
		h1 {
			font-size: 1.625rem;
		}
		.tools {
			gap: 0.75rem 0.375rem;
		}
		.bottom {
			position: sticky;
			z-index: 5;
			bottom: 0;
			display: flex;
			justify-content: center;
			gap: 0.5rem;
			margin-top: auto;
			padding: 0.25rem 0.5rem calc(0.25rem + env(safe-area-inset-bottom));
			border-top: 1px solid var(--line);
			background: var(--bg);
		}
		/* Large text on a small phone: narrower rather than out of the screen. */
		.bottom > :global(button) {
			flex-shrink: 1;
			min-width: 0;
		}
	}
</style>

<!-- The files of the open mail, each with its download. Nothing without files. -->
<script lang="ts">
	import { tick } from 'svelte';
	import Paperclip from '@lucide/svelte/icons/paperclip';
	import TriangleAlert from '@lucide/svelte/icons/triangle-alert';
	import { m } from '#lib/paraglide/messages.js';
	import { isolated, withoutBidi } from '../i18n/bidi';
	import { formatNumber, formatSize } from '../i18n/format';
	import { locale } from '../i18n/locale.svelte';
	import { Button, Dialog, ErrorMessage, messages } from '../ui';
	import type { Attachment, Attachments } from './attachments.svelte';
	import { keepStill } from './still';

	interface Props {
		attachments: Attachments;
		/** The files the text shows as images; `null` while it is not known. */
		shownImages: string[] | null;
	}

	let { attachments, shownImages }: Props = $props();

	/** An image of the text is a file to list only once the view left it out. */
	const files = $derived(
		attachments.files.filter((file) =>
			shownImages === null ? !file.in_text : !shownImages.includes(file.id)
		)
	);
	const failure = $derived(attachments.failure);

	let end = $state<HTMLElement>();
	$effect.pre(() => {
		void files.length;
		void failure;
		void attachments.complete;
		if (end) void keepStill(end);
	});

	let open = $state(false);
	let askedId = $state<string | null>(null);
	/** The file asked about, with the warning it has now; it leaves with its mail. */
	const asking = $derived(files.find((file) => file.id === askedId) ?? null);
	$effect(() => {
		if (!asking) open = false;
	});
	const askedName = $derived(isolated(asking?.name));

	const reason = (file: Attachment) =>
		file.warning === 'dangerous_mail' ? m.attachments_dangerous_mail() : m.attachments_risky_type();

	function ask(id: string) {
		askedId = id;
		open = true;
	}

	async function download(file: Attachment, confirmed: boolean) {
		// Not `disabled`, which would drop the focus.
		if (attachments.preparing(file.id)) return;
		if (file.warning && !confirmed) return ask(file.id);
		const problem = await attachments.download(file.id, confirmed);
		if (problem === 'confirm') ask(file.id);
		else if (problem) messages.show(problem.error);
	}

	function accept() {
		open = false;
		if (asking) void download(asking, true);
	}

	let heading = $state<HTMLElement>();
	async function retry() {
		await attachments.retry();
		await tick();
		// The button left with the focus.
		if (document.activeElement === document.body) heading?.focus({ preventScroll: true });
	}
</script>

{#if failure === 'failed'}
	<div class="failed">
		<ErrorMessage>{m.attachments_failed()}</ErrorMessage>
		<Button compact aria-disabled={attachments.retrying} onclick={retry}>
			{attachments.retrying ? m.attachments_listing() : m.inbox_retry()}
		</Button>
	</div>
{:else if failure === 'too_large'}
	<p class="quiet">{m.attachments_mail_too_large()}</p>
{:else if failure === 'missing'}
	<p class="quiet">{m.error_mail_missing()}</p>
{:else if files.length > 0}
	<div class="attachments">
		<h2 id="attachments" tabindex="-1" bind:this={heading}>
			<Paperclip size={19} aria-hidden="true" />
			{files.length === 1
				? m.attachments_one()
				: m.attachments_many({ count: formatNumber(files.length, locale.current) })}
		</h2>
		<!-- `list`: without its bullets, Safari no longer says that it is one. -->
		<ul role="list" aria-labelledby="attachments">
			{#each files as file (file.id)}
				{@const name = withoutBidi(file.name)}
				{@const busy = attachments.preparing(file.id)}
				<li>
					<div class="file">
						<p class="name"><bdi>{name}</bdi></p>
						{#if file.warning}
							<p class="risk">
								<TriangleAlert size={19} aria-hidden="true" />
								{reason(file)}
							</p>
						{/if}
						{#if file.in_text}
							<p class="quiet">{m.attachments_image_not_shown()}</p>
						{/if}
						{#if file.download === 'too_large'}
							<p class="quiet">{m.attachments_too_large()}</p>
						{:else if file.download === 'cloud_link'}
							<p class="quiet">{m.attachments_cloud_link()}</p>
						{/if}
					</div>
					{#if file.size !== null && file.download !== 'cloud_link'}
						<span class="size">{formatSize(file.size, locale.current)}</span>
					{/if}
					{#if file.download === 'yes'}
						<Button
							compact
							aria-disabled={busy}
							aria-label={busy
								? m.attachments_preparing_of({ name })
								: m.attachments_download_of({ name })}
							onclick={() => void download(file, false)}
						>
							{busy ? m.attachments_preparing() : m.attachments_download()}
						</Button>
					{/if}
				</li>
			{/each}
		</ul>
		{#if !attachments.complete}
			<p class="quiet more">{m.attachments_incomplete()}</p>
		{/if}
	</div>
{:else if !attachments.complete}
	<p class="quiet">{m.attachments_incomplete_none()}</p>
{/if}
<div class="end" bind:this={end}></div>

<Dialog
	bind:open
	title={m.attachments_confirm_title({ name: askedName })}
	description="{asking ? reason(asking) : ''} {m.attachments_confirm_text()}"
>
	{#snippet actions()}
		<Button onclick={() => (open = false)}>{m.action_cancel()}</Button>
		<Button variant="primary" onclick={accept}>{m.attachments_confirm()}</Button>
	{/snippet}
</Dialog>

<style>
	h2,
	.risk {
		display: flex;
		align-items: center;
		gap: 0.375rem;
	}
	h2 {
		font-size: 1rem;
		/* It takes the focus of the button that left, and is not a control. */
		outline: none;
	}
	h2 > :global(svg),
	.risk > :global(svg) {
		flex: none;
	}
	ul {
		margin: 0;
		padding: 0;
		list-style: none;
	}
	li {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: 0.25rem 0.75rem;
		padding-block: 0.625rem;
		border-bottom: 1px solid var(--line);
	}
	.file {
		flex: 1 1 12rem;
		min-width: 0;
	}
	/* Whole, on several lines if needed: the end of a name tells what it is. */
	.name {
		overflow-wrap: anywhere;
	}
	.risk {
		color: var(--danger);
	}
	.quiet,
	.size {
		color: var(--mute);
	}
	.quiet,
	.risk,
	.size {
		font-size: var(--small);
	}
	.size {
		white-space: nowrap;
	}
	.more {
		padding-top: 0.625rem;
	}
	.failed {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: 0.75rem;
	}
	/* Marks the place of what follows, and takes none of the space between two blocks. */
	.end {
		margin-top: -0.875rem;
	}
	/* The name has the whole width; its size and its button share the next line. */
	@media (max-width: 599.98px) {
		.file {
			flex-basis: 100%;
		}
		.size {
			flex: 1;
		}
	}
</style>

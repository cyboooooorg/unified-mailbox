<!-- The files of the open mail, each with its download. Nothing without files. -->
<script lang="ts">
	import Paperclip from '@lucide/svelte/icons/paperclip';
	import TriangleAlert from '@lucide/svelte/icons/triangle-alert';
	import { m } from '#lib/paraglide/messages.js';
	import { withoutBidi } from '../i18n/bidi';
	import { formatNumber, formatSize } from '../i18n/format';
	import { locale } from '../i18n/locale.svelte';
	import { Button, Dialog, ErrorMessage, messages } from '../ui';
	import type { Attachment, Attachments } from './attachments.svelte';

	interface Props {
		attachments: Attachments;
	}

	let { attachments }: Props = $props();

	const files = $derived(attachments.files);
	const failure = $derived(attachments.failure);

	let asking = $state.raw<Attachment | null>(null);
	let open = $state(false);
	// The file asked about leaves with its mail.
	$effect(() => {
		if (asking && !files.some((file) => file.id === asking!.id)) open = false;
	});

	const reason = (file: Attachment) =>
		file.warning === 'dangerous_mail' ? m.attachments_dangerous_mail() : m.attachments_risky_type();

	async function download(file: Attachment, confirmed: boolean) {
		// Not `disabled`, which would drop the focus.
		if (attachments.preparing(file.id)) return;
		if (file.warning && !confirmed) return ask(file);
		const problem = await attachments.download(file, confirmed);
		if (problem === 'confirm') ask(files.find((one) => one.id === file.id) ?? file);
		else if (problem) messages.show(problem.error);
	}

	function ask(file: Attachment) {
		asking = file;
		open = true;
	}

	function accept() {
		open = false;
		if (asking) void download(asking, true);
	}
</script>

{#if failure === 'failed'}
	<div class="failed">
		<ErrorMessage>{m.attachments_failed()}</ErrorMessage>
		<Button compact onclick={() => attachments.retry()}>{m.inbox_retry()}</Button>
	</div>
{:else if failure === 'too_large'}
	<p class="quiet">{m.attachments_mail_too_large()}</p>
{:else if files.length > 0}
	<div class="attachments">
		<h2 id="attachments">
			<Paperclip size={17} aria-hidden="true" />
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
						{#if file.download === 'too_large'}
							<p class="quiet">{m.attachments_too_large()}</p>
						{:else if file.download === 'cloud_link'}
							<p class="quiet">{m.attachments_cloud_link()}</p>
						{:else if file.warning}
							<p class="risk">
								<TriangleAlert size={16} aria-hidden="true" />
								{reason(file)}
							</p>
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
	</div>
{/if}

<Dialog
	bind:open
	title={m.attachments_confirm_title({ name: withoutBidi(asking?.name) })}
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
	.failed {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: 0.75rem;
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

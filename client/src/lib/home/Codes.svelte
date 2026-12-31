<!-- The one-time codes just received, to read and copy. Shows nothing without one. -->
<script lang="ts">
	import { tick } from 'svelte';
	import ChevronRight from '@lucide/svelte/icons/chevron-right';
	import { m } from '#lib/paraglide/messages.js';
	import { api } from '../api/app';
	import { isolated, withoutBidi } from '../i18n/bidi';
	import { formatDateTime } from '../i18n/format';
	import { locale } from '../i18n/locale.svelte';
	import { START, toSearch } from '../inbox/filters';
	import { formatMailTime } from '../inbox/time';
	import { copy } from '../reader/copy';
	import { withMail } from '../reader/address';
	import { Button, messages } from '../ui';
	import { createCodes, type Code } from './codes.svelte';

	const COPIED_MS = 5000;

	const codes = createCodes(api);
	let block = $state<HTMLElement>();
	/** The key of the code just copied. */
	let copied = $state<string | null>(null);
	let timer: ReturnType<typeof setTimeout> | undefined;
	$effect(() => () => clearTimeout(timer));

	const name = ({ senderName, sender }: Code) =>
		withoutBidi(senderName).trim() || withoutBidi(sender) || m.mail_no_sender();
	/** DMARC proves the address, not the name: its domain always shows. */
	const domain = ({ senderName, sender }: Code) =>
		withoutBidi(senderName).trim() ? withoutBidi(sender).split('@').at(-1) : '';
	const from = (code: Code) =>
		domain(code) ? `${isolated(name(code))} (${isolated(domain(code))})` : isolated(name(code));

	/** Six or eight digits are read in two halves. */
	const parts = (code: string): string[] =>
		/^(\d{6}|\d{8})$/.test(code)
			? [code.slice(0, code.length / 2), code.slice(code.length / 2)]
			: [code];

	const arrived = $derived(
		codes.arrived
			.map((one) => m.home_code_arrived({ code: parts(one.code).join(' '), sender: from(one) }))
			.join(' ')
	);
	const taken = $derived(codes.live.find(({ key }) => key === copied));

	async function take(code: Code, button: HTMLElement) {
		const done = await copy(code.code, button);
		clearTimeout(timer);
		copied = done ? code.key : null;
		if (done) {
			timer = setTimeout(() => (copied = null), COPIED_MS);
			return;
		}
		const text = button.closest('li')?.querySelector('.code');
		if (text) getSelection()?.selectAllChildren(text);
		messages.show(m.home_code_copy_failed());
	}

	// A code that leaves with the focus must not send the keyboard back to the top of the page.
	$effect.pre(() => {
		void codes.live;
		if (!block?.contains(document.activeElement)) return;
		void tick().then(() => {
			if (document.activeElement === document.body) block?.focus({ preventScroll: true });
		});
	});
</script>

<div class="sr-only" role="status">{arrived}</div>
<div class="sr-only" role="status">
	{taken ? m.home_code_copied_from({ sender: from(taken) }) : ''}
</div>

{#snippet who(code: Code)}
	<span class="who">
		<bdi class="name">{name(code)}</bdi>
		{#if domain(code)}<bdi class="mute">{domain(code)}</bdi>{/if}
		<time
			class="mute"
			datetime={code.receivedAt}
			title={formatDateTime(code.receivedAt, locale.current)}
		>
			{formatMailTime(code.receivedAt, new Date(), locale.current)}
		</time>
	</span>
{/snippet}

<div bind:this={block} tabindex="-1">
	{#if codes.live.length > 0}
		<ul aria-label={m.home_codes()}>
			{#each codes.live as code (code.key)}
				<li>
					<div class="top">
						<p class="code">
							{#each parts(code.code) as part, at (at)}<span>{part}</span>{/each}
						</p>
						<Button
							aria-label={copied === code.key
								? undefined
								: m.home_code_copy_from({ sender: from(code) })}
							onclick={(event: MouseEvent) => void take(code, event.currentTarget as HTMLElement)}
						>
							{copied === code.key ? m.home_code_copied() : m.home_code_copy()}
						</Button>
					</div>
					{#if code.mail === null}
						<p class="mail">{@render who(code)}</p>
					{:else}
						<!-- A fixed app path: there is nothing to resolve against a base. -->
						<!-- eslint-disable-next-line svelte/no-navigation-without-resolve -->
						<a class="mail" href={`/inbox${withMail(toSearch(START), code.mail)}`}>
							{@render who(code)}
							<ChevronRight size={19} aria-hidden="true" />
						</a>
					{/if}
				</li>
			{/each}
		</ul>
	{/if}
</div>

<style>
	.sr-only {
		position: absolute;
		width: 1px;
		height: 1px;
		overflow: hidden;
		clip-path: inset(50%);
		white-space: nowrap;
	}
	div:focus {
		outline: none;
	}
	ul {
		display: grid;
		gap: 0.75rem;
		margin: 0 0 1.5rem;
		padding: 0;
		list-style: none;
	}
	li {
		min-width: 0;
		padding: 0.875rem 0.875rem 0.25rem;
		border: 1px solid var(--line);
		border-radius: var(--radius-large);
	}
	.top {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		justify-content: space-between;
		gap: 0.5rem 1rem;
	}
	.code {
		min-width: 0;
		padding: 0 0.5rem;
		border-radius: var(--radius);
		background: var(--hl);
		color: var(--on-hl);
		font-size: 2rem;
		font-weight: 700;
		font-variant-numeric: tabular-nums;
		letter-spacing: 0.04em;
		line-height: 1.35;
		overflow-wrap: anywhere;
	}
	/* A margin, not a space: selected by hand, the code is copied whole. */
	.code span + span {
		margin-left: 0.625rem;
	}
	.mail {
		display: flex;
		align-items: center;
		gap: 0.625rem;
		min-height: 2.75rem;
		padding-block: 0.375rem;
		color: inherit;
		text-decoration: none;
	}
	.mail > :global(svg) {
		flex: none;
	}
	.who {
		display: flex;
		flex: 1;
		flex-wrap: wrap;
		align-items: baseline;
		gap: 0 0.5rem;
		min-width: 0;
		overflow-wrap: anywhere;
	}
	.name {
		font-weight: 700;
	}
	.mute {
		color: var(--mute);
		font-size: var(--small);
	}
	time {
		margin-left: auto;
	}
	@media (hover: hover) {
		a.mail:hover .name {
			text-decoration: underline;
			text-underline-offset: 0.2em;
		}
	}
</style>

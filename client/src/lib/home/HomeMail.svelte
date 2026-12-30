<!-- A mail in two lines, which opens it in the list. -->
<script lang="ts">
	import type { components } from '../api/schema';
	import { withoutBidi } from '../i18n/bidi';
	import { formatDateTime } from '../i18n/format';
	import { locale } from '../i18n/locale.svelte';
	import Recipients from '../i18n/Recipients.svelte';
	import { m } from '#lib/paraglide/messages.js';
	import { formatMailTime } from '../inbox/time';

	interface Props {
		mail: components['schemas']['MailDto'];
		now: Date;
		href: string;
	}

	let { mail, now, href }: Props = $props();

	const who = $derived(
		withoutBidi(mail.sender_name) || withoutBidi(mail.sender) || m.mail_no_sender()
	);
	/** What the message says around the names, which are markup of their own. */
	const to = $derived(m.mail_to({ names: '\u0000' }).split('\u0000'));
</script>

<!-- A fixed app path: there is nothing to resolve against a base. -->
<!-- eslint-disable-next-line svelte/no-navigation-without-resolve -->
<a class="mail" {href}>
	<span class="line">
		{#if mail.sent}
			<span class="who">{to[0]}<Recipients list={mail.recipients} />{to[1]}</span>
		{:else}
			<bdi class="who">{who}</bdi>
		{/if}
		{#if mail.gone}<span class="mute">{m.mail_gone_short()}</span>{/if}
		<time datetime={mail.received_at} title={formatDateTime(mail.received_at, locale.current)}>
			{formatMailTime(mail.received_at, now, locale.current)}
		</time>
	</span>
	<bdi class="text">{mail.summary || mail.subject || m.mail_no_subject()}</bdi>
</a>

<style>
	a {
		color: inherit;
		text-decoration: none;
	}
	.mail {
		display: block;
		padding-block: var(--row-y);
	}
	.line {
		display: flex;
		align-items: baseline;
		gap: 0.5rem;
	}
	.who {
		flex: 1;
		min-width: 0;
		overflow: hidden;
		font-weight: 700;
		text-overflow: ellipsis;
		white-space: nowrap;
	}
	time,
	.mute {
		color: var(--mute);
		font-size: var(--small);
	}
	.text {
		display: -webkit-box;
		overflow: hidden;
		-webkit-box-orient: vertical;
		-webkit-line-clamp: 3;
		line-clamp: 3;
		overflow-wrap: anywhere;
	}
	@media (hover: hover) {
		.mail:hover .who {
			text-decoration: underline;
			text-underline-offset: 0.2em;
		}
	}
</style>

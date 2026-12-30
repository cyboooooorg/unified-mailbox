<!-- The mails to reply, or those that wait for a reply: the newest, each with its button. -->
<script lang="ts">
	import { tick } from 'svelte';
	import Check from '@lucide/svelte/icons/check';
	import type { components } from '../api/schema';
	import { settleLabel } from '../moves/follow-up';
	import { IconButton } from '../ui';
	import HomeMail from './HomeMail.svelte';

	type Mail = components['schemas']['MailDto'];
	interface Props {
		title: string;
		/** How many there are, the ones not shown included. */
		count: string;
		mails: Mail[];
		now: Date;
		/** The list, with that mail open or none. */
		href: (mail: number | null) => string;
		onsettle: (mail: Mail) => void;
		/** The last mail shown has left, and the focus with it. */
		onempty: () => void;
	}

	let { title, count, mails, now, href, onsettle, onempty }: Props = $props();

	const id = $props.id();
	let list = $state<HTMLElement>();

	async function settle(mail: Mail, at: number) {
		const left = onempty;
		onsettle(mail);
		await tick();
		// The button left with its mail: the next one takes the focus.
		const buttons = list?.querySelectorAll('button');
		if (buttons?.length) buttons[Math.min(at, buttons.length - 1)].focus();
		else left();
	}
</script>

<section aria-labelledby={id}>
	<div class="title">
		<h2 {id}>{title}</h2>
		<!-- A fixed app path: there is nothing to resolve against a base. -->
		<!-- eslint-disable-next-line svelte/no-navigation-without-resolve -->
		<a href={href(null)}>{count}</a>
	</div>
	<ul bind:this={list}>
		{#each mails as mail, at (mail.id)}
			<li>
				<div class="grow"><HomeMail {mail} {now} href={href(mail.id)} /></div>
				<IconButton label={settleLabel([mail])} icon={Check} onclick={() => settle(mail, at)} />
			</li>
		{/each}
	</ul>
</section>

<style>
	section {
		margin-top: 2rem;
	}
	.title {
		display: flex;
		flex-wrap: wrap;
		align-items: baseline;
		justify-content: space-between;
		gap: 0 1rem;
	}
	.title a {
		display: inline-flex;
		align-items: center;
		min-height: 2.75rem;
		color: inherit;
		text-decoration: underline;
		text-underline-offset: 0.2em;
	}
	ul {
		margin: 0;
		padding: 0;
		list-style: none;
	}
	li {
		display: flex;
		align-items: center;
		gap: 0.25rem;
		border-bottom: 1px solid var(--line);
	}
	.grow {
		flex: 1;
		min-width: 0;
	}
</style>

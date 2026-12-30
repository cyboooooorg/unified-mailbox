<script lang="ts">
	import { onMount } from 'svelte';
	import House from '@lucide/svelte/icons/house';
	import Inbox from '@lucide/svelte/icons/inbox';
	import Settings from '@lucide/svelte/icons/settings';
	import { goto } from '$app/navigation';
	import { page } from '$app/state';
	import favicon from '#lib/assets/favicon.svg';
	import { m } from '#lib/paraglide/messages.js';
	import '../lib/ui/tokens.css';
	import '../lib/ui/base.css';
	import { locale } from '../lib/i18n/locale.svelte';
	import { session } from '../lib/auth/session.svelte';
	import { events } from '../lib/events/hub.svelte';
	import { mode } from '../lib/mode/mode.svelte';
	import Nav from '../lib/nav/Nav.svelte';
	import SimulationBadge from '../lib/nav/SimulationBadge.svelte';
	import { unread } from '../lib/nav/unread.svelte';
	import { openMail } from '../lib/reader/address';
	import { Messages } from '../lib/ui';
	import { narrow } from '../lib/ui/width.svelte';
	import type { LayoutProps } from './$types';

	let { children }: LayoutProps = $props();

	// app.html carries lang="en" until the stored language is known.
	onMount(() => {
		document.documentElement.lang = locale.current;
	});

	const onPairPage = $derived(page.url.pathname === '/pair');
	// A provider's consent page may come back to a browser that is not paired.
	const onConsentPage = $derived(page.url.pathname === '/accounts/oauth');

	// On a phone, the actions of an open mail take the place of the navigation.
	const reading = $derived(
		page.url.pathname === '/inbox' && openMail(new URLSearchParams(page.url.search)) !== null
	);

	// Only the screens that exist.
	const items = $derived([
		{ href: '/', label: m.home_title(), icon: House, owns: '/statistics' },
		{ href: '/inbox', label: m.inbox_title(), icon: Inbox },
		{ href: '/settings', label: m.settings_title(), icon: Settings }
	]);

	// One stream while the browser is paired, whatever the screen.
	$effect(() => {
		if (!session.signedIn) return;
		return events.start({ tokens: session.tokens, onUnauthorized: () => session.signOut() });
	});

	// The number in the title of every page.
	$effect(() => {
		if (session.signedIn) return unread.start();
	});

	// The simulation badge, and the setting it leads to.
	$effect(() => {
		if (session.signedIn) return mode.start();
	});

	// The routes are fixed app paths, so there is nothing to resolve against a base.
	$effect(() => {
		if (!session.signedIn && !onPairPage && !onConsentPage) {
			// eslint-disable-next-line svelte/no-navigation-without-resolve
			void goto('/pair', { replaceState: true });
		} else if (session.signedIn && onPairPage) {
			// eslint-disable-next-line svelte/no-navigation-without-resolve
			void goto('/', { replaceState: true });
		}
	});
</script>

<svelte:head>
	<link rel="icon" href={favicon} />
</svelte:head>

{#snippet nav()}
	{#if session.signedIn}
		<Nav {items} current={page.url.pathname} />
	{/if}
{/snippet}

<!-- In the order it is drawn: the keyboard and screen readers follow the document. -->
<div class="app" class:strip={narrow.current && mode.current === 'dry_run'}>
	{#if onConsentPage || session.signedIn !== onPairPage}
		{#if !narrow.current}
			{@render nav()}
		{:else if session.signedIn}
			<SimulationBadge strip />
		{/if}
		<div class="page">
			{@render children()}
		</div>
		{#if narrow.current && !reading}
			{@render nav()}
		{/if}
	{/if}
</div>
<Messages />

<style>
	.app {
		display: flex;
		flex-direction: column;
		min-height: 100vh;
		min-height: 100dvh;
		padding: env(safe-area-inset-top) env(safe-area-inset-right) 0 env(safe-area-inset-left);
	}
	/* The height of the simulation badge above the page. */
	.strip {
		--top-strip: var(--control);
	}
	.page {
		flex: 1;
		min-width: 0;
	}
	/* A page of panes is as tall as what is left under the navigation. */
	.app:has(:global([data-panes])) .page {
		display: flex;
		flex-direction: column;
	}
	/* Its panes scroll apart: it fills the window, no more. */
	@media (min-width: 900px) {
		.app:has(:global([data-panes])) {
			height: 100vh;
			height: 100dvh;
		}
		.app:has(:global([data-panes])) .page {
			min-height: 0;
		}
	}
</style>

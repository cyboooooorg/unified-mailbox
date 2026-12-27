<script lang="ts">
	import { onMount } from 'svelte';
	import Settings from '@lucide/svelte/icons/settings';
	import { goto } from '$app/navigation';
	import { page } from '$app/state';
	import favicon from '#lib/assets/favicon.svg';
	import { m } from '#lib/paraglide/messages.js';
	import '../lib/ui/tokens.css';
	import '../lib/ui/base.css';
	import { locale } from '../lib/i18n/locale.svelte';
	import { session } from '../lib/auth/session.svelte';
	import Nav from '../lib/nav/Nav.svelte';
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

	// Only the screens that exist.
	const items = $derived([{ href: '/settings', label: m.settings_title(), icon: Settings }]);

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
<div class="app">
	{#if onConsentPage || session.signedIn !== onPairPage}
		{#if !narrow.current}
			{@render nav()}
		{/if}
		<div class="page">
			{@render children()}
		</div>
		{#if narrow.current}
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
	.page {
		flex: 1;
		min-width: 0;
	}
</style>

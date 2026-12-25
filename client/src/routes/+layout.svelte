<script lang="ts">
	import { onMount } from 'svelte';
	import { goto } from '$app/navigation';
	import { page } from '$app/state';
	import favicon from '#lib/assets/favicon.svg';
	import '../lib/ui/tokens.css';
	import '../lib/ui/base.css';
	import { locale } from '../lib/i18n/locale.svelte';
	import { session } from '../lib/auth/session.svelte';
	import { Messages } from '../lib/ui';
	import type { LayoutProps } from './$types';

	let { children }: LayoutProps = $props();

	// app.html carries lang="en" until the stored language is known.
	onMount(() => {
		document.documentElement.lang = locale.current;
	});

	const onPairPage = $derived(page.url.pathname === '/pair');

	// The routes are fixed app paths, so there is nothing to resolve against a base.
	$effect(() => {
		if (!session.signedIn && !onPairPage) {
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

{#if session.signedIn !== onPairPage}
	{@render children()}
{/if}
<Messages />

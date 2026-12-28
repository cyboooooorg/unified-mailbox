<!-- The title of the tab: the unread mails of the inbox, the page, the app. -->
<script lang="ts">
	import { m } from '#lib/paraglide/messages.js';
	import { formatNumber } from '../i18n/format';
	import { locale } from '../i18n/locale.svelte';
	import { unread } from './unread.svelte';

	let { title }: { title: string } = $props();

	const count = $derived(unread.count ? `(${formatNumber(unread.count, locale.current)}) ` : '');
</script>

<svelte:head>
	<title>{count}{title} – {m.app_title()}</title>
</svelte:head>

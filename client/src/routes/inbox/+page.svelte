<script lang="ts">
	import { m } from '#lib/paraglide/messages.js';
	import MailList from '../../lib/inbox/MailList.svelte';
</script>

<svelte:head>
	<title>{m.inbox_title()} – {m.app_title()}</title>
</svelte:head>

<MailList />

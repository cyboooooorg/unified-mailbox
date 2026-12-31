<!-- What happened to the open mail, from its menu. -->
<script lang="ts">
	import { m } from '#lib/paraglide/messages.js';
	import type { components } from '../api/schema';
	import { Button, Dialog } from '../ui';
	import MailHistory from './MailHistory.svelte';

	interface Props {
		open: boolean;
		/** The mail. */
		id: number;
		/** Empty while they are not loaded. */
		tags: components['schemas']['TagDto'][];
	}

	let { open = $bindable(), id, tags }: Props = $props();
</script>

<Dialog bind:open title={m.history_title()}>
	<!-- Mounted with the dialog: each opening reads the log again. -->
	<MailHistory {id} {tags} />
	{#snippet actions()}
		<Button onclick={() => (open = false)}>{m.history_close()}</Button>
	{/snippet}
</Dialog>

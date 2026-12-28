<!-- The recipients of a mail, each isolated from the others and from what is around. -->
<script lang="ts">
	import { m } from '#lib/paraglide/messages.js';
	import { withoutBidi } from './bidi';

	let { list }: { list: string[] } = $props();

	const shown = $derived(list.map(withoutBidi).filter(Boolean));
</script>

{#each shown as one, index (index)}{index > 0 ? ', ' : ''}<bdi>
		{one}
	</bdi>{:else}{m.mail_no_recipient()}{/each}

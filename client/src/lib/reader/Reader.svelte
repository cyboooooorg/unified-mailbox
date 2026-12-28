<!-- The open mail, beside the list or in its place. -->
<script lang="ts">
	import ChevronLeft from '@lucide/svelte/icons/chevron-left';
	import { m } from '#lib/paraglide/messages.js';
	import { Button } from '../ui';
	import { twoPanes } from '../ui/width.svelte';
	import type { Reader } from './reader.svelte';

	interface Props {
		reader: Reader;
		/** Each new value moves the focus to the subject. */
		focus: number;
		onclose: () => void;
	}

	let { reader, focus, onclose }: Props = $props();

	let heading = $state<HTMLElement>();
	const title = $derived(
		reader.facts ? reader.facts.subject || m.mail_no_subject() : m.reader_loading()
	);

	$effect(() => {
		if (focus > 0) heading?.focus({ preventScroll: true });
	});
</script>

<section aria-labelledby="open-subject">
	{#if !twoPanes.current}
		<Button onclick={onclose}>
			<span class="back"><ChevronLeft size={19} aria-hidden="true" />{m.reader_back()}</span>
		</Button>
	{/if}
	<h1 id="open-subject" tabindex="-1" bind:this={heading}>{title}</h1>
</section>

<style>
	.back {
		display: flex;
		align-items: center;
		gap: 0.25rem;
	}
	h1 {
		overflow-wrap: anywhere;
	}
</style>

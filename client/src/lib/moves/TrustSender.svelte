<!-- "Always accept the sender" of the open mail: it asks first, with who it is about. -->
<script lang="ts">
	import { m } from '#lib/paraglide/messages.js';
	import { Button, Dialog, messages } from '../ui';
	import type { Movable } from './moves';
	import { comingBack, patternName, previewTrust, trustEffect, type TrustPreview } from './trust';

	interface Props {
		/** The open mail. */
		id: number;
		/** The user accepts the sender of this mail. */
		onaccept: (mail: Movable, preview: TrustPreview) => void;
	}

	let { id, onaccept }: Props = $props();

	let open = $state(false);
	let asked = $state.raw<{ mail: Movable; preview: TrustPreview } | null>(null);
	/** The latest question: an older answer is dropped. */
	let latest = 0;

	// Another mail is open: the question was about the one before.
	$effect(() => {
		void id;
		open = false;
	});

	/** About the open mail. */
	export async function ask(mail: Movable) {
		const mine = ++latest;
		const preview = await previewTrust(mail.id);
		if (mine !== latest || mail.id !== id) return;
		if (typeof preview === 'string') {
			messages.show(preview);
		} else if (preview.trusted && comingBack(preview) === 0) {
			messages.show(m.trust_nothing({ name: patternName(preview) }));
		} else {
			asked = { mail, preview };
			open = true;
		}
	}

	function accept(mail: Movable, preview: TrustPreview) {
		open = false;
		onaccept(mail, preview);
	}
</script>

{#if asked}
	{@const { mail, preview } = asked}
	<Dialog
		bind:open
		title={m.trust_title({ name: patternName(preview) })}
		description={trustEffect(preview)}
	>
		{#snippet actions()}
			<Button onclick={() => (open = false)}>{m.action_cancel()}</Button>
			<Button variant="primary" onclick={() => accept(mail, preview)}>
				{preview.trusted ? m.move_to_inbox() : m.trust_accept()}
			</Button>
		{/snippet}
	</Dialog>
{/if}

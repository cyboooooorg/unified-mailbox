<!-- Archive or trash: disabled, never removed, when it applies to none of the mails. -->
<script lang="ts">
	import Archive from '@lucide/svelte/icons/archive';
	import Trash from '@lucide/svelte/icons/trash-2';
	import { m } from '#lib/paraglide/messages.js';
	import { IconButton } from '../ui';
	import { applies, type Movable, type MoveTarget } from './moves';

	interface Props {
		to: 'archive' | 'trash';
		mails: Movable[];
		onmove: (to: MoveTarget) => void;
		tabindex?: number;
	}

	let { to, mails, onmove, tabindex }: Props = $props();
</script>

<IconButton
	label={to === 'archive' ? m.move_archive() : m.move_to_trash()}
	icon={to === 'archive' ? Archive : Trash}
	disabled={!mails.some((mail) => applies(to, mail))}
	{tabindex}
	onclick={() => onmove(to)}
/>

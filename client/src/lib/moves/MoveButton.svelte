<!--
	Archive or trash: disabled, never removed, when it applies to none of the mails. It keeps
	the focus then, which `disabled` would drop: the press that disables it is its own.
-->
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

	const off = $derived(!mails.some((mail) => applies(to, mail)));
</script>

<IconButton
	label={to === 'archive' ? m.move_archive() : m.move_to_trash()}
	icon={to === 'archive' ? Archive : Trash}
	aria-disabled={off}
	{tabindex}
	onclick={() => {
		if (!off) onmove(to);
	}}
/>

<!-- The moves with no button of their own, for the open mail and for a selection. -->
<script lang="ts">
	import Ellipsis from '@lucide/svelte/icons/ellipsis';
	import { m } from '#lib/paraglide/messages.js';
	import { Menu } from '../ui';
	import { applies, type Movable, type MoveTarget } from './moves';

	let { mails, onmove }: { mails: Movable[]; onmove: (to: MoveTarget) => void } = $props();

	const item = (to: MoveTarget, label: string) => ({
		label,
		disabled: !mails.some((mail) => applies(to, mail)),
		onselect: () => onmove(to)
	});
	const junk = $derived(mails.length > 0 && mails.every((mail) => mail.location === 'junk'));
</script>

<Menu
	label={m.move_more()}
	icon={Ellipsis}
	items={[
		item('inbox', junk ? m.move_not_spam() : m.move_to_inbox()),
		item('junk', m.move_to_junk())
	]}
/>

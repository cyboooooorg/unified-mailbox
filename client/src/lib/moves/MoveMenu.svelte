<!-- What has no button of its own, for the open mail and for a selection. -->
<script lang="ts">
	import Ellipsis from '@lucide/svelte/icons/ellipsis';
	import { m } from '#lib/paraglide/messages.js';
	import { Menu } from '../ui';
	import { lockChanges, makesLocked, type Lockable } from './locks';
	import { applies, type Movable, type MoveTarget } from './moves';

	interface Props {
		mails: (Movable & Lockable)[];
		onmove: (to: MoveTarget) => void;
		onlock: (locked: boolean) => void;
	}

	let { mails, onmove, onlock }: Props = $props();

	const item = (to: MoveTarget, label: string) => ({
		label,
		disabled: !mails.some((mail) => applies(to, mail)),
		onselect: () => onmove(to)
	});
	const locks = $derived(makesLocked(mails));
	const junk = $derived(mails.length > 0 && mails.every((mail) => mail.location === 'junk'));
</script>

<Menu
	label={m.move_more()}
	icon={Ellipsis}
	items={[
		item('inbox', junk ? m.move_not_spam() : m.move_to_inbox()),
		item('junk', m.move_to_junk()),
		{
			label: locks ? m.lock_lock() : m.lock_unlock(),
			disabled: lockChanges(mails, locks).length === 0,
			onselect: () => onlock(locks)
		}
	]}
/>

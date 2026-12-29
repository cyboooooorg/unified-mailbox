<!-- What has no button of its own, for the open mail and for a selection. -->
<script lang="ts">
	import Ellipsis from '@lucide/svelte/icons/ellipsis';
	import { m } from '#lib/paraglide/messages.js';
	import { Menu } from '../ui';
	import { lockChanges, makesLocked, type Lockable } from './locks';
	import { applies, type Movable, type MoveTarget } from './moves';

	interface Props {
		mails: (Movable & Lockable & { muted: boolean })[];
		onmove: (to: MoveTarget) => void;
		onlock: (locked: boolean) => void;
		/** For the open mail only: a selection has no conversation. */
		onmute?: (muted: boolean) => void;
	}

	let { mails, onmove, onlock, onmute }: Props = $props();

	const item = (to: MoveTarget, label: string) => ({
		label,
		disabled: !mails.some((mail) => applies(to, mail)),
		onselect: () => onmove(to)
	});
	const locks = $derived(makesLocked(mails));
	const muted = $derived(mails.some((mail) => mail.muted));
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
		},
		...(onmute
			? [{ label: muted ? m.mute_unmute() : m.mute_mute(), onselect: () => onmute(!muted) }]
			: [])
	]}
/>

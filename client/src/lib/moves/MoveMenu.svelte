<!-- What has no button of its own, for the open mail and for a selection. -->
<script lang="ts">
	import Ellipsis from '@lucide/svelte/icons/ellipsis';
	import { m } from '#lib/paraglide/messages.js';
	import { Menu } from '../ui';
	import { mayConfirm, mayCorrect, type Correctable } from './corrections';
	import { settleable, settleLabel, type Followed } from './follow-up';
	import { leavesOut, leftOutChanges, type Countable } from './left-out';
	import { lockChanges, makesLocked, type Lockable } from './locks';
	import { applies, type Movable, type MoveTarget } from './moves';

	interface Props {
		mails: (Movable & Lockable & Correctable & Countable & Followed)[];
		onmove: (to: MoveTarget) => void;
		/** For the open mail only; `null` when its sender may not be trusted. */
		ontrust?: (() => void) | null;
		onlock: (locked: boolean) => void;
		/** For the open mail only: a selection has no conversation. */
		onmute?: (muted: boolean) => void;
		/** Opens the list of tags; for the open mail only, as the next one. */
		ontag?: () => void;
		onphishing?: (phishing: boolean) => void;
		onconfirm: () => void;
		onleaveout: (leftOut: boolean) => void;
		onsettle: () => void;
		/** For the open mail only. */
		onhistory?: () => void;
	}

	let {
		mails,
		onmove,
		ontrust,
		onlock,
		onmute,
		ontag,
		onphishing,
		onconfirm,
		onleaveout,
		onsettle,
		onhistory
	}: Props = $props();

	const item = (to: MoveTarget, label: string) => ({
		label,
		disabled: !mails.some((mail) => applies(to, mail)),
		onselect: () => onmove(to)
	});
	const locks = $derived(makesLocked(mails));
	const leaves = $derived(leavesOut(mails));
	const muted = $derived(mails.some((mail) => mail.muted));
	const correctable = $derived(mails.some(mayCorrect));
	const phishing = $derived(mails.some((mail) => mail.is_phishing));
	const settles = $derived(settleable(mails).length > 0);
	const junk = $derived(mails.length > 0 && mails.every((mail) => mail.location === 'junk'));
</script>

<Menu
	label={m.move_more()}
	icon={Ellipsis}
	items={[
		...(settles ? [{ label: settleLabel(mails), onselect: onsettle }] : []),
		item('inbox', junk ? m.move_not_spam() : m.move_to_inbox()),
		...(ontrust === undefined
			? []
			: [{ label: m.trust_menu(), disabled: ontrust === null, onselect: () => ontrust?.() }]),
		item('junk', m.move_to_junk()),
		{
			label: m.correct_confirm_spam(),
			disabled: !mails.some(mayConfirm),
			onselect: onconfirm
		},
		...(onphishing
			? [
					{
						label: phishing ? m.correct_clear_phishing() : m.correct_report_phishing(),
						disabled: !correctable,
						onselect: () => onphishing(!phishing)
					}
				]
			: []),
		...(ontag ? [{ label: m.correct_change_tag(), disabled: !correctable, onselect: ontag }] : []),
		{
			label: locks ? m.lock_lock() : m.lock_unlock(),
			disabled: lockChanges(mails, locks).length === 0,
			onselect: () => onlock(locks)
		},
		...(onmute
			? [{ label: muted ? m.mute_unmute() : m.mute_mute(), onselect: () => onmute(!muted) }]
			: []),
		{
			label: leaves ? m.left_out_leave() : m.left_out_count(),
			disabled: leftOutChanges(mails, leaves).length === 0,
			onselect: () => onleaveout(leaves)
		},
		...(onhistory ? [{ label: m.history_see(), onselect: onhistory }] : [])
	]}
/>

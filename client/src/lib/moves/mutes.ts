/** What the screens say of a muted conversation. */
import { formatNumber } from '../i18n/format';
import { locale } from '../i18n/locale.svelte';
import { m } from '#lib/paraglide/messages.js';
import { undoText, type Moved } from './moves';

/** What the server did: the mails it archives, and the job that does it. */
export interface Muted {
	job: number | null;
	archiving: number[];
}

/** The key, in the list and in the open mail. */
export const MUTE_KEY = 'm';

const number = (count: number) => formatNumber(count, locale.current);

export function mutedText(archived: number): string {
	if (archived === 0) return m.mute_done_none();
	return archived === 1 ? m.mute_done_one() : m.mute_done({ count: number(archived) });
}

/** What to say once the mails are archived; `null`: nothing to add. */
export function muteEndText({ failed, unsure }: Moved): string | null {
	if (unsure) return m.move_unsure();
	if (failed === 0) return null;
	return failed === 1 ? m.mute_failed_one() : m.mute_failed({ count: number(failed) });
}

/** An undo unmutes, then puts the mails back: which of the two failed. */
export function muteUndoText(unmuted: boolean, back: Moved): string {
	if (unmuted) return undoText(back);
	const all = !back.unsure && back.failed === 0;
	return all ? m.mute_undo_refused() : `${m.mute_undo_refused()} ${undoText(back)}`;
}

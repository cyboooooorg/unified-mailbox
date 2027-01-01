/** Where the user may send mails, which mails go there, and what the screens say of it. */
import type { components } from '../api/schema';
import { formatNumber } from '../i18n/format';
import { locale } from '../i18n/locale.svelte';
import { m } from '#lib/paraglide/messages.js';

type Schemas = components['schemas'];
export type MoveTarget = Schemas['MoveTargetDto'];
/** Where a mail is; `folder_path` for a folder only. */
export type Place = Pick<Schemas['MailDto'], 'location' | 'folder_path'> & {
	/** Where the mail is put back: in the junk, what it was. The user who sends it there confirms it. */
	spam_confirmed?: boolean;
};
/** What a move needs to know of a mail. */
export type Movable = Place & Pick<Schemas['MailDto'], 'id' | 'sent' | 'gone'>;

/** By the key pressed, in the list and in the open mail. */
export const MOVE_KEYS: Record<string, MoveTarget> = {
	e: 'archive',
	'#': 'trash',
	Delete: 'trash',
	'!': 'junk',
	i: 'inbox'
};

export const samePlace = (a: Place, b: Place): boolean =>
	a.location === b.location && (a.folder_path ?? null) === (b.folder_path ?? null);

/**
 * The open mail once it is at this place. Whether it was confirmed as spam is only sure when
 * it leaves the junk: the server says the rest.
 */
export const placedAt = <T extends Place & { spam_confirmed: boolean }>(
	mail: T,
	place: Place
): T => ({
	...mail,
	...place,
	spam_confirmed: mail.spam_confirmed && place.location === 'junk'
});

/** Whether the server would move the mail: it leaves the others where they are. */
export function applies(to: MoveTarget, mail: Movable): boolean {
	if (mail.gone || mail.sent || mail.location === 'sent' || mail.location === to) return false;
	return mail.location !== 'trash' || to === 'inbox';
}

const number = (count: number) => formatNumber(count, locale.current);

export function movedText(to: MoveTarget, count: number): string {
	const one = {
		archive: m.move_archived_one,
		inbox: m.move_inbox_one,
		junk: m.move_junk_one,
		trash: m.move_trash_one
	};
	const many = {
		archive: m.move_archived,
		inbox: m.move_inbox,
		junk: m.move_junk,
		trash: m.move_trash
	};
	return count === 1 ? one[to]() : many[to]({ count: number(count) });
}

/** What became of a move or of its undo; `unsure`: nobody can say how many failed. */
export interface Moved {
	failed: number;
	unsure: boolean;
	/** The server did not start the undo: nothing was taken back. */
	refused?: boolean;
}

/** What to say once a move of `count` mails has ended; `null`: nothing to add. */
export function endText(to: MoveTarget, count: number, { failed, unsure }: Moved): string | null {
	if (unsure) return m.move_unsure();
	if (failed === 0) return null;
	const lost = failed === 1 ? m.move_failed_one() : m.move_failed({ count: number(failed) });
	return failed < count ? m.move_partly({ done: movedText(to, count - failed), lost }) : lost;
}

export function undoText({ failed, unsure }: Moved): string {
	if (unsure) return m.move_undo_unsure();
	if (failed === 0) return m.move_undone();
	return failed === 1 ? m.move_undo_failed_one() : m.move_undo_failed({ count: number(failed) });
}

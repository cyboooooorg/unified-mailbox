/** Which mails the user may lock or unlock, and what the screens say of it. */
import type { components } from '../api/schema';
import { formatNumber } from '../i18n/format';
import { locale } from '../i18n/locale.svelte';
import { m } from '#lib/paraglide/messages.js';

/** What a lock needs to know of a mail. */
export type Lockable = Pick<components['schemas']['MailDto'], 'id' | 'locked' | 'gone'>;

/** The key, in the list and in the open mail. */
export const LOCK_KEY = 'v';

/** Whether the action on these mails locks them: as long as one of them is not. */
export function makesLocked(mails: Lockable[]): boolean {
	const there = mails.filter((mail) => !mail.gone);
	const asked = there.length > 0 ? there : mails;
	return asked.length === 0 || asked.some((mail) => !mail.locked);
}

/** Those the action changes: the others are left out, so that Undo leaves them alone. */
export const lockChanges = <T extends Lockable>(mails: T[], locked: boolean): T[] =>
	mails.filter((mail) => !mail.gone && mail.locked !== locked);

/** What became of a choice. */
export interface Locked {
	/** Neither the server nor the mailbox has it. */
	failed: number;
	/** The server holds it, and writes it to the mailbox later. */
	waiting: number;
	/** The server holds it, in a mailbox that cannot. */
	unsupported: number;
}

export function lockedText(locked: boolean, count: number): string {
	if (count === 1) return locked ? m.lock_locked_one() : m.lock_unlocked_one();
	const shown = { count: formatNumber(count, locale.current) };
	return locked ? m.lock_locked(shown) : m.lock_unlocked(shown);
}

/** What to say once the mailbox has answered; `null`: nothing to add. */
export function lockEndText(
	locked: boolean,
	{ failed, waiting, unsupported }: Locked
): string | null {
	if (failed === 1) return m.lock_failed_one();
	if (failed > 1) return m.lock_failed({ count: formatNumber(failed, locale.current) });
	if (unsupported > 0) return locked ? m.lock_unsupported() : m.lock_still_there();
	return waiting > 0 ? m.lock_waiting() : null;
}

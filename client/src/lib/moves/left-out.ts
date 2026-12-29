/** Leaving mails out of the statistics, and what the screens say of it. */
import type { components } from '../api/schema';
import { formatNumber } from '../i18n/format';
import { locale } from '../i18n/locale.svelte';
import type { Some } from '../inbox/list.svelte';
import { m } from '#lib/paraglide/messages.js';

/** What the statistics need to know of a mail. */
export type Countable = Pick<components['schemas']['MailDto'], 'id' | 'location' | 'left_out'>;

/** No number counts the sent folder: the server leaves its mails alone. */
const mayLeaveOut = (mail: Countable): boolean => mail.location !== 'sent';

/** Whether the choice leaves these mails out: as soon as one of them is counted. */
export const leavesOut = (mails: Countable[]): boolean =>
	!mails.some(mayLeaveOut) || mails.some((mail) => mayLeaveOut(mail) && !mail.left_out);

/** Those the choice changes. */
export const leftOutChanges = <T extends Countable>(mails: T[], leftOut: boolean): T[] =>
	mails.filter((mail) => mayLeaveOut(mail) && mail.left_out !== leftOut);

const number = (count: number) => formatNumber(count, locale.current);

export function leftOutText(count: number, leftOut: boolean): string {
	if (leftOut) return count === 1 ? m.left_out_one() : m.left_out_many({ count: number(count) });
	return count === 1 ? m.left_out_again_one() : m.left_out_again({ count: number(count) });
}

const failedText = (count: number): string =>
	count === 1 ? m.left_out_failed_one() : m.left_out_failed({ count: number(count) });

/** What to say once the server has answered for `asked` mails; `null`: nothing to add. */
export function leftOutEndText(
	asked: number,
	leftOut: boolean,
	{ changed, failed }: Some
): string | null {
	if (changed.length === asked) return null;
	if (changed.length === 0) return failed > 0 ? failedText(failed) : m.left_out_none();
	const said = leftOutText(changed.length, leftOut);
	return failed > 0 ? `${said} ${failedText(failed)}` : said;
}

/** Of a choice taken back. */
export const leftOutUndoText = ({ failed }: Some): string =>
	failed === 0 ? m.move_undone() : failedText(failed);

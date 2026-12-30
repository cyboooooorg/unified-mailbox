/** The mails to reply and those that wait for a reply, and what the screens say of them. */
import type { components } from '../api/schema';
import { formatNumber } from '../i18n/format';
import { locale } from '../i18n/locale.svelte';
import type { Some } from '../inbox/list.svelte';
import { m } from '#lib/paraglide/messages.js';

type Mail = components['schemas']['MailDto'];
export type FollowUp = 'to_reply' | 'waiting';
/** What tells the state of a mail. */
export type Followed = Pick<
	Mail,
	'id' | 'to_reply' | 'waiting' | 'location' | 'muted' | 'tag' | 'is_phishing'
>;

/** Says that nothing more is expected of the mail. */
export const SETTLE_KEY = 'd';

/** The state the server gave, unless something chosen here since has ended it. */
export function followUpOf(mail: Omit<Followed, 'id'>): FollowUp | null {
	if (mail.muted) return null;
	if (mail.to_reply) {
		const left = mail.location !== 'inbox' || mail.is_phishing || mail.tag === 'spam';
		return left ? null : 'to_reply';
	}
	return mail.waiting && mail.location !== 'trash' ? 'waiting' : null;
}

export const settleable = <T extends Followed>(mails: T[]): T[] =>
	mails.filter((mail) => followUpOf(mail) !== null);

const onlyWaiting = (mails: Followed[]) =>
	settleable(mails).every((mail) => followUpOf(mail) === 'waiting');

/** What the button and the menu say, for mails of which one at least is in a state. */
export const settleLabel = (mails: Followed[]): string =>
	onlyWaiting(mails) ? m.follow_up_stop() : m.follow_up_handled();

const number = (count: number) => formatNumber(count, locale.current);

/** `waiting`: all of them waited for a reply. */
export function settledText(count: number, waiting: boolean): string {
	if (waiting) {
		return count === 1 ? m.follow_up_stopped_one() : m.follow_up_stopped({ count: number(count) });
	}
	return count === 1 ? m.follow_up_settled_one() : m.follow_up_settled({ count: number(count) });
}

export const settleFailedText = (count: number): string =>
	count === 1 ? m.follow_up_failed_one() : m.follow_up_failed({ count: number(count) });

/** What to say once the server has answered for `asked` mails; `null`: nothing to add. */
export function settleEndText(
	asked: number,
	waiting: boolean,
	{ changed, failed }: Some
): string | null {
	if (changed.length === asked) return null;
	if (changed.length === 0) return failed > 0 ? settleFailedText(failed) : m.left_out_none();
	const said = settledText(changed.length, waiting);
	return failed > 0 ? `${said} ${settleFailedText(failed)}` : said;
}

/** Of a choice taken back. */
export const settleUndoText = ({ failed }: Some): string =>
	failed === 0 ? m.move_undone() : settleFailedText(failed);

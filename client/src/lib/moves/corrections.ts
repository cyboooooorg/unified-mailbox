/** Which mails the user may correct, and what the screens say of it. */
import type { components } from '../api/schema';
import { formatNumber } from '../i18n/format';
import { locale } from '../i18n/locale.svelte';
import type { Confirmed } from '../inbox/list.svelte';
import { m } from '#lib/paraglide/messages.js';

type Mail = components['schemas']['MailDto'];

/** What a correction needs to know of a mail. */
export type Correctable = Pick<
	Mail,
	'id' | 'location' | 'sent' | 'gone' | 'tag' | 'sorted' | 'is_phishing' | 'spam_confirmed'
>;

/** The key that opens the tags of the open mail. */
export const TAG_KEY = 'l';

/** Whether the server takes a correction: a mail the user sent is never sorted. */
export const mayCorrect = (mail: Pick<Mail, 'sent' | 'gone'>): boolean => !mail.sent && !mail.gone;

/** Whether the mail waits in the junk for the user's word. */
export const mayConfirm = (
	mail: Pick<Mail, 'sent' | 'gone' | 'location' | 'spam_confirmed'>
): boolean => mayCorrect(mail) && mail.location === 'junk' && !mail.spam_confirmed;

const number = (count: number) => formatNumber(count, locale.current);

/** `name`: the one the user gave to the tag. The mail does not move: it is said where one may think so. */
export function taggedText(mail: Pick<Mail, 'location'>, tag: string, name: string): string {
	const said = m.correct_tagged({ tag: name });
	const junk = mail.location === 'junk';
	if (junk === (tag === 'spam')) return said;
	return `${said} ${junk ? m.correct_stays_in_junk() : m.correct_not_moved()}`;
}

export function phishingText(mail: Pick<Mail, 'location'>, phishing: boolean): string {
	if (phishing) return m.correct_phishing();
	const said = m.correct_not_phishing();
	return mail.location === 'junk' ? `${said} ${m.correct_stays_in_junk()}` : said;
}

export const confirmedText = (count: number): string =>
	count === 1 ? m.correct_spam_one() : m.correct_spam({ count: number(count) });

/** What to say once the server has answered for `asked` mails; `null`: nothing to add. */
export function confirmEndText(asked: number, { changed, failed }: Confirmed): string | null {
	if (changed.length === asked) return null;
	const lost =
		failed === 1 ? m.correct_spam_failed_one() : m.correct_spam_failed({ count: number(failed) });
	if (changed.length === 0) return failed > 0 ? lost : m.correct_spam_none();
	return failed > 0 ? `${confirmedText(changed.length)} ${lost}` : confirmedText(changed.length);
}

/** Of a confirmation taken back. */
export function confirmUndoText({ failed }: Confirmed): string {
	if (failed === 0) return m.move_undone();
	return failed === 1
		? m.correct_spam_undo_failed_one()
		: m.correct_spam_undo_failed({ count: number(failed) });
}

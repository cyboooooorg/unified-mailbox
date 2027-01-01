/** Always accepting the sender of a mail: when it may be asked, and what the screens say. */
import { api } from '../api/app';
import { describeError } from '../api/errors';
import type { components } from '../api/schema';
import { withoutBidi } from '../i18n/bidi';
import { formatNumber } from '../i18n/format';
import { locale } from '../i18n/locale.svelte';
import { m } from '#lib/paraglide/messages.js';
import { endText, movedText, type Moved } from './moves';

type Schemas = components['schemas'];
export type TrustPreview = Schemas['TrustSenderDto'];

/** As the server does: anybody can write the address of a mail that is not verified. */
export const mayTrust = (
	mail: Pick<Schemas['MailDetailDto'], 'sender' | 'sent' | 'is_phishing' | 'authenticated'>
): boolean => mail.sender !== null && !mail.sent && !mail.is_phishing && mail.authenticated;

const number = (count: number) => formatNumber(count, locale.current);

/** The address, or the domain with an `@`, so that it does not read as a name. */
export const patternName = ({ pattern, kind }: TrustPreview): string =>
	withoutBidi(kind === 'domain' ? `@${pattern}` : pattern);

const params = (id: number) => ({ params: { path: { id } } });
/** Only a refusal has a reason worth reading. */
const reason = (status: number, error: unknown) =>
	status === 409 ? describeError(error) : m.trust_failed();

/** What accepting the sender of this mail would do, or why it cannot be asked. */
export async function previewTrust(id: number): Promise<TrustPreview | string> {
	const answer = await api.GET('/api/v1/mails/{id}/trust-sender', params(id)).catch(() => null);
	if (!answer) return m.trust_failed();
	return answer.data ?? reason(answer.response.status, answer.error);
}

/** Accepts the sender of this mail: the job that moves its mails, or why it was refused. */
export async function startTrust(id: number): Promise<number | string> {
	const answer = await api.POST('/api/v1/mails/{id}/trust-sender', params(id)).catch(() => null);
	if (!answer) return m.trust_failed();
	return answer.data?.job_id ?? reason(answer.response.status, answer.error);
}

/** How many mails come back to the inbox. */
export const comingBack = ({ rescues_mail, others }: TrustPreview): number =>
	others + Number(rescues_mail);

/** What the dialog says will happen. */
export function trustEffect(preview: TrustPreview): string {
	const { trusted, kind, rescues_mail, others } = preview;
	const back = rescues_mail
		? others === 0
			? m.trust_this()
			: others === 1
				? m.trust_this_and_one()
				: m.trust_this_and_many({ count: number(others) })
		: others === 1
			? m.trust_one()
			: m.trust_many({ count: number(others) });
	return [
		trusted ? m.trust_already() : m.trust_effect(),
		...(!trusted && kind === 'domain' ? [m.trust_domain()] : []),
		...(comingBack(preview) > 0 ? [back] : [])
	].join(' ');
}

/** What to say once it is asked for; the mails are on their way. */
export function trustedText(preview: TrustPreview): string {
	const count = comingBack(preview);
	const moved = count > 0 ? [movedText('inbox', count)] : [];
	if (preview.trusted) return moved.join(' ');
	return [m.trust_done({ name: patternName(preview) }), ...moved].join(' ');
}

/** What to say once the mails have moved; `null`: nothing to add. */
export function trustEndText(preview: TrustPreview, end: Moved): string | null {
	// Nothing was to move: an unread end says nothing of use.
	if (comingBack(preview) === 0) return null;
	const text = endText('inbox', comingBack(preview), end);
	if (text === null || preview.trusted) return text;
	return [m.trust_done({ name: patternName(preview) }), text].join(' ');
}

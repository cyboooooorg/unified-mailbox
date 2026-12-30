import type { components } from '../api/schema';
import { withoutBidi } from '../i18n/bidi';
import { formatDate } from '../i18n/format';
import type { Language } from '../i18n/locale.svelte';
import { m } from '#lib/paraglide/messages.js';
import {
	startOfDay,
	type Chip,
	type InStatistics,
	type MailState,
	type Period,
	type Place
} from './filters';

type Tag = components['schemas']['TagDto'];
type Account = components['schemas']['AccountDto'];

type Message = (inputs?: object, in_?: { locale: Language }) => string;

/** The names of the default tags, until the user gives them theirs. */
const DEFAULT_TAGS: Record<string, Message> = {
	important: m.tag_default_important,
	personal: m.tag_default_personal,
	work: m.tag_default_work,
	transaction: m.tag_default_transaction,
	notification: m.tag_default_notification,
	newsletter: m.tag_default_newsletter,
	promotion: m.tag_default_promotion,
	spam: m.tag_default_spam
};

/** What the default tags are for, until the user says it. */
const DEFAULT_DESCRIPTIONS: Record<string, Message> = {
	important: m.tag_default_important_description,
	personal: m.tag_default_personal_description,
	work: m.tag_default_work_description,
	transaction: m.tag_default_transaction_description,
	notification: m.tag_default_notification_description,
	newsletter: m.tag_default_newsletter_description,
	promotion: m.tag_default_promotion_description,
	spam: m.tag_default_spam_description
};

/** The translated description of a default tag; empty for another. */
export function defaultDescription(key: string): string {
	return Object.hasOwn(DEFAULT_DESCRIPTIONS, key) ? DEFAULT_DESCRIPTIONS[key]() : '';
}

/** The name of a tag; its key while the tags are not loaded, or once it was deleted. */
export function tagName(key: string, tags: Tag[]): string {
	const own = tags.find((tag) => tag.key === key)?.name;
	return own ?? (Object.hasOwn(DEFAULT_TAGS, key) ? DEFAULT_TAGS[key]() : key);
}

const LANGUAGES: Language[] = ['en', 'fr'];

/** The names a tag answers to in a search: the user's own, or the default ones in each language. */
export function searchedNames({ key, name }: Pick<Tag, 'key' | 'name'>): string[] {
	if (name != null) return [name];
	if (!Object.hasOwn(DEFAULT_TAGS, key)) return [];
	return LANGUAGES.map((language) => DEFAULT_TAGS[key]({}, { locale: language }));
}

export const PLACE_NAMES: Record<Place, () => string> = {
	inbox: () => m.place_inbox(),
	archive: () => m.place_archive(),
	junk: () => m.place_junk(),
	sent: () => m.place_sent(),
	trash: () => m.place_trash()
};

export const STATE_NAMES: Record<MailState, () => string> = {
	unread: () => m.filters_unread(),
	to_reply: () => m.filters_to_reply(),
	waiting: () => m.filters_waiting(),
	locked: () => m.filters_locked(),
	muted: () => m.filters_muted(),
	gone: () => m.filters_gone(),
	phishing: () => m.filters_phishing(),
	tagged: () => m.filters_tagged(),
	sort_failed: () => m.filters_sort_failed()
};

export const STATISTICS_NAMES: Record<InStatistics, () => string> = {
	counted: () => m.filters_statistics_counted(),
	'left-out': () => m.filters_statistics_left_out()
};

export function periodName(period: Period, language: Language): string {
	if ('last' in period) {
		const names = {
			today: m.period_today,
			'2d': m.period_2d,
			'7d': m.period_7d,
			'30d': m.period_30d
		};
		return names[period.last]();
	}
	const date = (day: string | null) => (day ? formatDate(startOfDay(day)!, language) : null);
	const from = date(period.from);
	const to = date(period.to);
	if (from && to) return from === to ? from : m.period_between({ from, to });
	return from ? m.period_since({ from }) : m.period_until({ to: to! });
}

/** What a chip says. */
export function chipName(
	chip: Chip,
	known: { tags: Tag[]; accounts: Account[]; language: Language }
): string {
	const email = (id: number) =>
		known.accounts.find((account) => account.id === id)?.email ?? `${m.filters_account()} ${id}`;
	switch (chip.kind) {
		case 'everywhere':
			return m.filters_everywhere();
		case 'place':
			return PLACE_NAMES[chip.place]();
		case 'folder':
			// Two accounts may have a folder of the same name.
			return known.accounts.length > 1
				? `${chip.folder.path} (${email(chip.folder.account)})`
				: chip.folder.path;
		case 'spam_hidden':
			return m.filters_spam_hidden();
		case 'state':
			return STATE_NAMES[chip.state]();
		case 'tag':
			return tagName(chip.key, known.tags);
		case 'untagged':
			return m.filters_untagged();
		case 'account':
			return email(chip.id);
		case 'sender':
			return m.filters_sender({ address: withoutBidi(chip.address) });
		case 'from':
			return m.filters_sender({ address: withoutBidi(chip.text) });
		case 'text':
			return m.filters_text({ text: withoutBidi(chip.text) });
		case 'statistics':
			return STATISTICS_NAMES[chip.statistics]();
		case 'period':
			return periodName(chip.period, known.language);
	}
}

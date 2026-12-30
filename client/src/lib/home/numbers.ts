import { START, type Filters } from '../inbox/filters';

/** What asks for something, and what never does. A tag the user made is to be read. */
const ATTENTION = 'important';
const NOT_TO_READ = [ATTENTION, 'notification', 'newsletter', 'promotion', 'spam'];

/** The unread mails of the inbox: also the number in the title of the tab. */
export const UNREAD: Filters = { ...START, states: ['unread'] };

/** The mails sorted since yesterday, wherever they went but the junk and the trash. */
const RECENT: Filters = { ...START, places: [], period: { last: '2d' } };

export interface HomeFilters {
	/** `null` without the tag that says so. */
	attention: Filters | null;
	/** `null` when no tag is to be read: an empty list of tags would match every mail. */
	toRead: Filters | null;
	sorted: Filters;
	sortedAs: (tag: string) => Filters;
	spam: Filters;
	phishing: Filters;
	failed: Filters;
	toReply: Filters;
	/** Sent, and without a reply yet. */
	unanswered: Filters;
}

/**
 * The filters of each number of Home. The request that counts and the link that opens the
 * list both come from them, so the list holds what was counted.
 */
export function homeFilters(tags: string[]): HomeFilters {
	const toRead = tags.filter((key) => !NOT_TO_READ.includes(key));
	return {
		attention: tags.includes(ATTENTION) ? { ...UNREAD, tags: [ATTENTION] } : null,
		toRead: toRead.length > 0 ? { ...UNREAD, tags: toRead } : null,
		sorted: { ...RECENT, states: ['tagged'] },
		sortedAs: (tag) => ({ ...RECENT, tags: [tag] }),
		spam: { ...RECENT, places: ['inbox', 'junk'], tags: ['spam'] },
		phishing: { ...START, states: ['unread', 'phishing'] },
		failed: { ...START, states: ['unread', 'sort_failed'] },
		toReply: { ...START, states: ['to_reply'] },
		unanswered: { ...START, places: [], states: ['waiting'] }
	};
}

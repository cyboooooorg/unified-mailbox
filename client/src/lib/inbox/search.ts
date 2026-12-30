// What is typed in the search field: a line becomes filters, or an error.
import type { components } from '../api/schema';
import { withoutBidi } from '../i18n/bidi';
import { m } from '#lib/paraglide/messages.js';
import {
	folderTree,
	hasWord,
	isInboxAlone,
	isTooLong,
	SEARCH_CHARS,
	SEARCH_MAX,
	sameFolder,
	startOfDay,
	tidy,
	withState,
	type Filters,
	type Folder,
	type MailState,
	type Place
} from './filters';
import { searchedNames } from './names';

type Schemas = components['schemas'];

/** What the values are looked up in; `null` until it is loaded. */
export interface Known {
	tags: Pick<Schemas['TagDto'], 'key' | 'name'>[] | null;
	accounts: Pick<Schemas['AccountDto'], 'id' | 'email'>[] | null;
	folders: Schemas['MailFoldersDto']['folders'] | null;
}

export type SearchError =
	| { code: 'no_value' | 'exclusion'; operator: string }
	| {
			code:
				| 'unknown_state'
				| 'unknown_tag'
				| 'unknown_account'
				| 'unknown_folder'
				| 'not_a_day'
				| 'not_available';
			value: string;
	  }
	/** Both as they were typed. */
	| { code: 'no_day_between'; after: string; before: string }
	| { code: 'no_word' | 'too_long' | 'too_many' }
	| { code: 'not_loaded'; what: 'tags' | 'accounts' | 'folders' };

class Refused extends Error {
	constructor(readonly error: SearchError) {
		super(error.code);
	}
}
const refuse = (error: SearchError): never => {
	throw new Refused(error);
};

/** Without case nor accents, as the server compares. */
const fold = (text: string): string =>
	text.normalize('NFD').replace(/\p{M}/gu, '').toLowerCase().trim();

type Operator = 'from' | 'tag' | 'account' | 'in' | 'is' | 'after' | 'before';
/** Both languages, whatever the one of the screens. Folded, as every name below. */
const OPERATORS = new Map<string, Operator>([
	['de', 'from'],
	['expediteur', 'from'],
	['from', 'from'],
	['etiquette', 'tag'],
	['tag', 'tag'],
	['label', 'tag'],
	['compte', 'account'],
	['account', 'account'],
	['dossier', 'in'],
	['dans', 'in'],
	['folder', 'in'],
	['in', 'in'],
	['est', 'is'],
	['is', 'is'],
	['apres', 'after'],
	['depuis', 'after'],
	['after', 'after'],
	['avant', 'before'],
	['before', 'before']
]);

const UNTAGGED = ['aucune', 'aucun', 'none'];

const PLACES = new Map<string, Place | 'everywhere'>([
	['reception', 'inbox'],
	['inbox', 'inbox'],
	['archives', 'archive'],
	['archive', 'archive'],
	['indesirables', 'junk'],
	['indesirable', 'junk'],
	['junk', 'junk'],
	['spam', 'junk'],
	['envoyes', 'sent'],
	['sent', 'sent'],
	['corbeille', 'trash'],
	['trash', 'trash'],
	['partout', 'everywhere'],
	['tout', 'everywhere'],
	['tous', 'everywhere'],
	['everywhere', 'everywhere'],
	['all', 'everywhere']
]);

/** Without hyphens, underscores nor spaces. */
const STATES = new Map<string, MailState | 'later'>([
	['nonlu', 'unread'],
	['nonlus', 'unread'],
	['unread', 'unread'],
	['verrouille', 'locked'],
	['verrouilles', 'locked'],
	['locked', 'locked'],
	['ensourdine', 'muted'],
	['sourdine', 'muted'],
	['ignore', 'muted'],
	['ignoree', 'muted'],
	['ignorees', 'muted'],
	['muted', 'muted'],
	['absent', 'gone'],
	['absents', 'gone'],
	['introuvable', 'gone'],
	['introuvables', 'gone'],
	['disparu', 'gone'],
	['missing', 'gone'],
	['gone', 'gone'],
	['hameconnage', 'phishing'],
	['phishing', 'phishing'],
	['trie', 'tagged'],
	['tries', 'tagged'],
	['sorted', 'tagged'],
	['triechoue', 'sort_failed'],
	['sortfailed', 'sort_failed'],
	['arepondre', 'to_reply'],
	['repondre', 'to_reply'],
	['toreply', 'to_reply'],
	['enattente', 'waiting'],
	['attente', 'waiting'],
	['waiting', 'waiting'],
	// Snoozed (#246).
	['reporte', 'later'],
	['reportes', 'later'],
	['rappel', 'later'],
	['snoozed', 'later']
]);

const isoDay = (date: Date): string =>
	[
		String(date.getFullYear()).padStart(4, '0'),
		String(date.getMonth() + 1).padStart(2, '0'),
		String(date.getDate()).padStart(2, '0')
	].join('-');

const dayBefore = (day: Date): Date =>
	new Date(day.getFullYear(), day.getMonth(), day.getDate() - 1);

/** A day, and the operator as it was typed. */
interface Bound {
	day: Date;
	typed: string;
}

/** `YYYY-MM-DD`, or the day first; without a year, the last such day. */
function readDay(value: string, now: Date): Date | null {
	if (/^\d{4}-\d{2}-\d{2}$/.test(value)) return startOfDay(value);
	const parts = /^(\d{1,2})\/(\d{1,2})(?:\/(\d{4}|\d{2}))?$/.exec(value);
	if (!parts) return null;
	const [, day, month, year] = parts;
	const of = (one: number | string) =>
		startOfDay(`${one}-${month.padStart(2, '0')}-${day.padStart(2, '0')}`);
	if (year) return of(year.length === 2 ? `20${year}` : year);
	// 29 February is eight years away at most.
	for (let back = 0; back <= 8; back++) {
		const date = of(now.getFullYear() - back);
		if (date && date <= now) return date;
	}
	return null;
}

/** Adds what is not there yet. */
const added = <T>(list: T[], more: T[], same = (a: T, b: T) => a === b): T[] =>
	more.reduce((all, one) => (all.some((other) => same(other, one)) ? all : [...all, one]), list);

const sameText = (a: string, b: string): boolean => fold(a) === fold(b);

function addTexts(list: string[], more: string[]): string[] {
	for (const text of more) {
		if (!hasWord(text)) refuse({ code: 'no_word' });
		if (isTooLong(text)) refuse({ code: 'too_long' });
	}
	const all = added(list, more, sameText);
	return all.length > SEARCH_MAX ? refuse({ code: 'too_many' }) : all;
}

/**
 * An operator at the start of a word, `-` before it included, and its value: quoted, in the
 * quotes a phone types too, or up to the next space.
 */
const OPERATOR = /(^|\s)(-?)(\p{L}[\p{L}\p{M}\p{N}_-]*):(?:["“”„«]([^"“”»]*)(?:["“”»]|$)|(\S*))/gu;

function read(line: string, filters: Filters, known: Known, now: Date): Filters {
	const tags: string[] = [];
	const accounts: number[] = [];
	const from: string[] = [];
	const places: Place[] = [];
	const folders: Folder[] = [];
	const states: MailState[] = [];
	let untagged = filters.untagged;
	let everywhere = false;
	let after: Bound | null = null;
	let before: Bound | null = null;

	const day = (value: string) => readDay(value, now) ?? refuse({ code: 'not_a_day', value });
	const readers: Record<Operator, (value: string, name: string) => void> = {
		from: (value) => from.push(tidy(value)),
		tag(value) {
			const name = fold(value);
			if (UNTAGGED.includes(name)) {
				untagged = true;
				return;
			}
			const all = known.tags ?? refuse({ code: 'not_loaded', what: 'tags' });
			const found = all.filter((tag) =>
				[tag.key, ...searchedNames(tag)].some((one) => fold(one) === name)
			);
			if (found.length === 0) refuse({ code: 'unknown_tag', value });
			tags.push(...found.map((tag) => tag.key));
		},
		account(value) {
			const all = known.accounts ?? refuse({ code: 'not_loaded', what: 'accounts' });
			const found = all.filter(({ email }) => fold(email).includes(fold(value)));
			if (found.length === 0) refuse({ code: 'unknown_account', value });
			accounts.push(...found.map(({ id }) => id));
		},
		in(value) {
			const place = PLACES.get(fold(value));
			if (place === 'everywhere') everywhere = true;
			else if (place) places.push(place);
			else {
				const all = known.folders ?? refuse({ code: 'not_loaded', what: 'folders' });
				const found = [...new Set(all.map((folder) => folder.account_id))].flatMap((account) =>
					folderTree(all.filter((one) => one.account_id === account).map(({ path }) => path))
						.filter(({ path }) => fold(path) === fold(value))
						.map(({ path }) => ({ account, path }))
				);
				if (found.length === 0) refuse({ code: 'unknown_folder', value });
				folders.push(...found);
			}
		},
		is(value) {
			const state = STATES.get(fold(value).replace(/[-_\s]/g, ''));
			if (state === 'later') refuse({ code: 'not_available', value });
			else states.push(state ?? refuse({ code: 'unknown_state', value }));
		},
		after: (value, name) => (after = { day: day(value), typed: `${name}:${value}` }),
		before: (value, name) => (before = { day: day(value), typed: `${name}:${value}` })
	};

	const rest = tidy(
		line.replace(
			OPERATOR,
			(typed: string, _space, minus: string, name: string, quoted?: string, plain?: string) => {
				const operator = OPERATORS.get(fold(name));
				if (!operator) return typed;
				if (minus) refuse({ code: 'exclusion', operator: name });
				const value = (quoted ?? plain ?? '').trim();
				if (value === '') refuse({ code: 'no_value', operator: name });
				readers[operator](value, name);
				return ' ';
			}
		)
	);

	const next: Filters = {
		...filters,
		tags: added(filters.tags, tags),
		untagged,
		accounts: added(filters.accounts, accounts),
		states: states.reduce((all, state) => withState(all, state, true), filters).states,
		from: addTexts(filters.from, from),
		text: addTexts(filters.text, rest === '' ? [] : [rest]),
		period: periodOf(filters.period, after, before)
	};

	const inboxAlone = isInboxAlone(filters);
	const searched = (of: Filters) => of.text.length > 0 || of.from.length > 0 || of.sender !== null;
	if (everywhere) return { ...next, places: [], folders: [] };
	if (places.length > 0 || folders.length > 0) {
		// Inbox was there from the start: what is typed takes its place.
		next.places = added(inboxAlone ? [] : filters.places, places);
		next.folders = added(filters.folders, folders, sameFolder);
	} else if (
		inboxAlone &&
		((!searched(filters) && searched(next)) || next.states.includes('waiting'))
	) {
		next.places = [];
	}
	return next;
}

function periodOf(old: Filters['period'], after: Bound | null, before: Bound | null) {
	if (!after && !before) return old;
	const typedFrom = after && isoDay(after.day);
	// The day of `before` is left out, the last one of a period is not.
	const typedTo = before && isoDay(dayBefore(before.day));
	if (after && before && isoDay(after.day) > isoDay(dayBefore(before.day))) {
		refuse({ code: 'no_day_between', after: after.typed, before: before.typed });
	}
	const kept = old && !('last' in old) ? old : { from: null, to: null };
	const from = typedFrom ?? kept.from;
	const to = typedTo ?? kept.to;
	// The older bound goes when it leaves no day.
	return from && to && from > to ? { from: typedFrom, to: typedTo } : { from, to };
}

/** The filters once `line` is added to them: all of it, or the first thing not understood. */
export function applySearch(
	line: string,
	filters: Filters,
	known: Known,
	now: Date
): Filters | { error: SearchError } {
	try {
		return read(line, filters, known, now);
	} catch (error) {
		if (error instanceof Refused) return { error: error.error };
		throw error;
	}
}

export function searchErrorText(error: SearchError): string {
	switch (error.code) {
		case 'no_value':
			return m.search_error_no_value({ operator: error.operator });
		case 'exclusion':
			return m.search_error_exclusion({ operator: error.operator });
		case 'no_day_between':
			return m.search_error_no_day_between({ after: error.after, before: error.before });
		case 'no_word':
			return m.search_error_no_word();
		case 'too_long':
			return m.search_error_too_long({ max: SEARCH_CHARS });
		case 'too_many':
			return m.search_error_too_many({ max: SEARCH_MAX });
		case 'not_loaded':
			return {
				tags: m.search_error_tags_not_loaded,
				accounts: m.search_error_accounts_not_loaded,
				folders: m.search_error_folders_not_loaded
			}[error.what]();
	}
	const value = withoutBidi(error.value);
	switch (error.code) {
		case 'unknown_state':
			return m.search_error_unknown_state({ value });
		case 'unknown_tag':
			return m.search_error_unknown_tag({ value });
		case 'unknown_account':
			return m.search_error_unknown_account({ value });
		case 'unknown_folder':
			return m.search_error_unknown_folder({ value });
		case 'not_a_day':
			return m.search_error_not_a_day({ value });
		case 'not_available':
			return m.search_error_not_available({ value });
	}
}

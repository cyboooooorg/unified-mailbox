import { m } from '#lib/paraglide/messages.js';
import type { components } from '../api/schema';
import { defaultDescription, searchedNames, tagName } from '../inbox/names';

type Tag = components['schemas']['TagDto'];

/** What the server takes, in characters. */
export const NAME_CHARS = 40;
export const DESCRIPTION_CHARS = 500;

/** The colours offered, those of Mailbot. Data: a style takes one through a variable. */
export const TAG_COLORS = [
	{ value: '#e8590c', name: () => m.tags_color_orange() },
	{ value: '#f59f00', name: () => m.tags_color_amber() },
	{ value: '#74b816', name: () => m.tags_color_lime() },
	{ value: '#2f9e44', name: () => m.tags_color_green() },
	{ value: '#0c8599', name: () => m.tags_color_teal() },
	{ value: '#1971c2', name: () => m.tags_color_blue() },
	{ value: '#4263eb', name: () => m.tags_color_indigo() },
	{ value: '#7048e8', name: () => m.tags_color_violet() },
	{ value: '#ae3ec9', name: () => m.tags_color_purple() },
	{ value: '#e64980', name: () => m.tags_color_pink() },
	{ value: '#c92a2a', name: () => m.tags_color_red() },
	{ value: '#868e96', name: () => m.tags_color_grey() }
];

/** The first colour no tag has; the first of all once each is used. */
export function firstUnusedColor(tags: Tag[]): string {
	const used = new Set(tags.map(({ color }) => color.toLowerCase()));
	return (TAG_COLORS.find(({ value }) => !used.has(value)) ?? TAG_COLORS[0]).value;
}

export interface Texts {
	name: string;
	description: string;
}

/**
 * The texts to send. A default tag keeps `null`, and so follows the language, for
 * a text that is the translated one, or one left as the page opened it while the
 * server had none.
 */
export function textsToSend(
	tag: Tag | null,
	typed: Texts,
	opened: Texts
): { name: string | null; description: string | null } {
	const name = typed.name.trim();
	const description = typed.description.trim();
	if (!tag?.is_default) return { name, description };
	const kept = (stored: string | null, sent: string, before: string, translated: string) =>
		sent === translated || (stored === null && sent === before.trim()) ? null : sent;
	return {
		name: kept(tag.name, name, opened.name, tagName(tag.key, [])),
		description: kept(tag.description, description, opened.description, defaultDescription(tag.key))
	};
}

/**
 * Whether saving makes `tag` (`null`: a new one) read as another. `sent` is the
 * name to save, `opened` the one the page showed: a name left as it was is not
 * judged. A default tag that takes its names back answers to one in each language.
 */
export function nameRefused(
	tag: Tag | null,
	sent: string | null,
	opened: string,
	tags: Tag[]
): boolean {
	const key = tag?.key ?? null;
	if (sent !== null) {
		return (tag === null || sent !== opened.trim()) && nameTaken(sent, tags, key);
	}
	if (tag === null || tag.name === null) return false;
	return searchedNames({ key: tag.key, name: null }).some((name) => nameTaken(name, tags, key));
}

/**
 * Whether another tag reads as `name`, ignoring case: the server compares the
 * stored names only, and an untouched default has none.
 */
export function nameTaken(name: string, tags: Tag[], ownKey: string | null): boolean {
	const wanted = name.trim().toLowerCase();
	return tags.some(
		(tag) =>
			tag.key !== ownKey && searchedNames(tag).some((other) => other.toLowerCase() === wanted)
	);
}

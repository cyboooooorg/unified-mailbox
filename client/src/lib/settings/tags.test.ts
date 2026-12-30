import { afterEach, describe, expect, it } from 'vitest';
import type { components } from '../api/schema';
import { locale } from '../i18n/locale.svelte';
import { firstUnusedColor, nameRefused, nameTaken, TAG_COLORS, textsToSend } from './tags';

type Tag = components['schemas']['TagDto'];

const tag = (key: string, over: Partial<Tag> = {}): Tag => ({
	key,
	name: null,
	description: null,
	color: '#868e96',
	is_default: true,
	deletable: true,
	mail_count: 0,
	...over
});
const own = (key: string, name: string) =>
	tag(key, { name, description: 'Invented.', is_default: false });

afterEach(() => locale.set('en'));

describe('textsToSend', () => {
	const work = tag('work');
	const english = {
		name: 'Work',
		description: 'Professional exchanges that need no immediate action.'
	};
	const french = {
		name: 'Travail',
		description: "Échanges professionnels qui ne demandent pas d'action immédiate."
	};
	const nothing = { name: null, description: null };

	it('trims what is typed', () => {
		const typed = { name: '  Invoices ', description: '\n Receipts. ' };
		expect(textsToSend(null, typed, { name: '', description: '' })).toEqual({
			name: 'Invoices',
			description: 'Receipts.'
		});
	});

	it.each([
		['en', english],
		['fr', french]
	] as const)('sends null for the translated texts of a default, in %s', (language, texts) => {
		locale.set(language);
		const typed = { name: ` ${texts.name} `, description: `${texts.description}\n` };
		expect(textsToSend(work, typed, { name: '', description: '' })).toEqual(nothing);
	});

	it('sends null for what was left as opened, though the language changed since', () => {
		locale.set('fr');
		expect(textsToSend(work, english, english)).toEqual(nothing);
	});

	it('sends each text of the user, and null for the other one', () => {
		const typed = { name: 'Job', description: english.description };
		expect(textsToSend(work, typed, english)).toEqual({ name: 'Job', description: null });
	});

	it('keeps a stored text left as opened', () => {
		const renamed = tag('work', { name: 'Job' });
		const opened = { name: 'Job', description: english.description };
		expect(textsToSend(renamed, opened, opened)).toEqual({ name: 'Job', description: null });
	});

	it('sends the texts of a tag that is not a default, whatever they say', () => {
		const mine = own('mine', 'Work');
		expect(textsToSend(mine, english, english)).toEqual(english);
	});
});

describe('nameTaken', () => {
	const tags = [tag('work'), tag('spam'), own('invoices', 'Factures'), own('a', 'Été')];

	it.each(['en', 'fr'] as const)(
		'finds the names of the others, ignoring case, in %s',
		(language) => {
			locale.set(language);
			expect(nameTaken(' FACTURES ', tags, null)).toBe(true);
			expect(nameTaken('été', tags, null)).toBe(true);
			// A default the user has not renamed, in either language.
			expect(nameTaken('work', tags, null)).toBe(true);
			expect(nameTaken('travail', tags, null)).toBe(true);
			expect(nameTaken('Ete', tags, null)).toBe(false);
			expect(nameTaken('Voyages', tags, null)).toBe(false);
		}
	);

	it('leaves out the tag being edited', () => {
		expect(nameTaken('factures', tags, 'invoices')).toBe(false);
		expect(nameTaken('Travail', tags, 'work')).toBe(false);
	});

	it('forgets the default name of a renamed tag', () => {
		expect(nameTaken('Work', [tag('work', { name: 'Job' })], null)).toBe(false);
	});
});

describe('nameRefused', () => {
	const renamed = tag('work', { name: 'Job' });
	const travail = own('travail', 'Travail');

	it('refuses a default name taken back while another tag has it in either language', () => {
		expect(nameRefused(renamed, null, 'Job', [renamed, travail])).toBe(true);
		expect(nameRefused(renamed, null, 'Job', [renamed, own('other', 'work')])).toBe(true);
		expect(nameRefused(renamed, null, 'Job', [renamed])).toBe(false);
	});

	it('does not judge a default name that was never changed', () => {
		const work = tag('work');
		expect(nameRefused(work, null, 'Work', [work, travail])).toBe(false);
	});

	it('judges a new name, and not one left as it was', () => {
		expect(nameRefused(travail, 'Travail', 'Travail', [tag('work'), travail])).toBe(false);
		expect(nameRefused(travail, 'Work', 'Travail', [tag('work'), travail])).toBe(true);
		expect(nameRefused(null, 'Travail', '', [travail])).toBe(true);
	});
});

describe('firstUnusedColor', () => {
	it('has the twelve of Mailbot', () => {
		expect(TAG_COLORS.map(({ value }) => value).join(' ')).toBe(
			'#e8590c #f59f00 #74b816 #2f9e44 #0c8599 #1971c2 #4263eb #7048e8 #ae3ec9 #e64980 #c92a2a #868e96'
		);
		expect(new Set(TAG_COLORS.map(({ name }) => name())).size).toBe(12);
	});

	it('is the first no tag has, whatever the case', () => {
		const used = [tag('a', { color: '#E8590C' }), tag('b', { color: '#74b816' })];
		expect(firstUnusedColor(used)).toBe('#f59f00');
	});

	it('is the first of all once each is used', () => {
		const used = TAG_COLORS.map(({ value }) => tag(value, { color: value }));
		expect(firstUnusedColor(used)).toBe('#e8590c');
	});
});

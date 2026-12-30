import { afterEach, beforeEach, describe, expect, it } from 'vitest';
import type { components } from '../api/schema';
import { locale } from '../i18n/locale.svelte';
import { START, type Filters } from './filters';
import { applySearch, searchErrorText, type Known, type SearchError } from './search';

type Tag = components['schemas']['TagDto'];

const tag = (key: string, name: string | null = null): Tag => ({
	key,
	name,
	description: null,
	color: '#000000',
	is_default: name === null,
	deletable: true,
	mail_count: 0
});
const known: Known = {
	tags: [
		tag('transaction'),
		tag('promotion'),
		tag('spam'),
		tag('work', 'Boulot'),
		tag('clients', 'Été')
	],
	accounts: [
		{ id: 1, email: 'ann@example.com' },
		{ id: 2, email: 'ann@example.org' },
		{ id: 3, email: 'bob@other.example' }
	],
	folders: [
		{ account_id: 1, path: 'Factures/Énergie' },
		{ account_id: 2, path: 'factures' },
		{ account_id: 2, path: 'Clients/Acme' },
		{ account_id: 2, path: 'Archive' }
	]
};
const now = new Date(2026, 0, 10, 12, 0);

const filters = (change: Partial<Filters>): Filters => ({ ...START, ...change });
const apply = (line: string, from = START, data = known, at = now) =>
	applySearch(line, from, data, at);
/** What the line changes of the starting filters. */
const typed = (line: string, change: Partial<Filters>, from = START, at = now) =>
	expect(apply(line, from, known, at), line).toEqual({ ...from, ...change });
const fails = (line: string, error: SearchError, from = START, data = known) =>
	expect(apply(line, from, data), line).toEqual({ error });

beforeEach(() => locale.set('en'));
afterEach(() => locale.set('en'));

describe("Mailbot's cases", () => {
	it('reads every operator of a line, and leaves the rest as text', () => {
		typed(
			'facture de:"Jean Dupont" Étiquette:promotions avant:2026-01-05 Après:15/12 est:non-lu dossier:Corbeille',
			{
				text: ['facture'],
				from: ['Jean Dupont'],
				tags: ['promotion'],
				// Until the 5th, excluded.
				period: { from: '2025-12-15', to: '2026-01-04' },
				states: ['unread'],
				places: ['trash']
			}
		);
	});

	it('reads a folder by its path, and a state with an accent', () => {
		typed('tag:transaction dossier:Factures/Energie est:verrouillé', {
			tags: ['transaction'],
			folders: [{ account: 1, path: 'Factures/Énergie' }],
			places: [],
			states: ['locked']
		});
	});

	it('leaves an unknown operator as text', () => {
		typed('http://exemple.example rdv:demain étiquette:aucune', {
			text: ['http://exemple.example rdv:demain'],
			untagged: true,
			places: []
		});
	});
});

describe('the grammar', () => {
	it.each(['de:amazon', 'DE:amazon', 'from:amazon', 'expéditeur:amazon', 'Expediteur:amazon'])(
		'knows the names in both languages, whatever the case and accents: %s',
		(line) => typed(line, { from: ['amazon'], places: [] })
	);

	it.each([
		'de:"Jean Dupont"',
		'de:“Jean Dupont”',
		'de:„Jean Dupont“',
		'de:«Jean Dupont»',
		'de:«\u00a0Jean Dupont\u00a0»',
		'de:"Jean Dupont'
	])('takes the quotes of a phone too: %s', (line) =>
		typed(line, { from: ['Jean Dupont'], places: [] })
	);

	it('goes on after a quoted value', () => {
		typed('de:"Jean Dupont" facture', { from: ['Jean Dupont'], text: ['facture'], places: [] });
	});

	it('wants an operator at the start of a word', () => {
		typed('(de:x) "de:x', { text: ['(de:x) "de:x'], places: [] });
	});

	it('makes one text of the words left', () => {
		typed('  relevé   de:edf  bancaire ', { text: ['relevé bancaire'], from: ['edf'], places: [] });
	});

	it('changes nothing for an empty line', () => {
		expect(apply('   ')).toEqual(START);
	});
});

describe('the values', () => {
	it.each([
		['étiquette:"Achats & factures"', 'transaction'],
		['tag:"purchases & INVOICES"', 'transaction'],
		['label:transaction', 'transaction'],
		['tag:boulot', 'work'],
		['tag:work', 'work'],
		['tag:ete', 'clients']
	])('finds a tag by its key or name, in both languages: %s', (line, key) =>
		typed(line, { tags: [key] })
	);

	it('forgets the default name of a tag renamed', () => {
		fails('tag:travail', { code: 'unknown_tag', value: 'travail' });
	});

	it.each(['aucune', 'aucun', 'none'])('finds the mails without a tag: %s', (value) =>
		typed(`tag:${value}`, { untagged: true })
	);

	it('finds the accounts by a part of their address', () => {
		typed('compte:EXAMPLE.com', { accounts: [1] });
		typed('account:ann', { accounts: [1, 2] });
	});

	it.each([
		['réception', 'inbox'],
		['inbox', 'inbox'],
		['archives', 'archive'],
		['archive', 'archive'],
		['indésirables', 'junk'],
		['indesirable', 'junk'],
		['junk', 'junk'],
		['spam', 'junk'],
		['envoyés', 'sent'],
		['sent', 'sent'],
		['corbeille', 'trash'],
		['trash', 'trash']
	] as const)('knows the places: %s', (value, place) => typed(`in:${value}`, { places: [place] }));

	it.each(['partout', 'tout', 'tous', 'everywhere', 'all'])('knows everywhere: %s', (value) => {
		typed(`dans:${value} folder:trash`, { places: [], folders: [] });
		typed(`in:${value}`, { places: [], folders: [] }, filters({ places: ['junk'] }));
	});

	it('finds a folder in every account that has it, a parent too', () => {
		typed('dossier:factures', {
			places: [],
			folders: [
				{ account: 1, path: 'Factures' },
				{ account: 2, path: 'factures' }
			]
		});
		fails('dossier:Acme', { code: 'unknown_folder', value: 'Acme' });
	});

	it.each([
		['unread', ['non-lu', 'nonlu', 'non_lus', '"non lus"', 'unread']],
		['locked', ['verrouillé', 'verrouilles', 'locked']],
		['muted', ['en-sourdine', 'sourdine', 'ignoré', 'ignorée', 'ignorées', 'muted']],
		['gone', ['absent', 'absents', 'introuvable', 'introuvables', 'disparu', 'missing', 'gone']],
		['phishing', ['hameçonnage', 'phishing']],
		['tagged', ['trié', 'triés', 'sorted']],
		['sort_failed', ['tri-échoué', 'sort-failed']]
	] as const)('knows the state %s', (state, values) => {
		for (const value of values) typed(`est:${value}`, { states: [state] });
		typed(`is:${values[0]}`, { states: [state] });
	});

	it.each([
		'à-répondre',
		'répondre',
		'to-reply',
		'en-attente',
		'attente',
		'waiting',
		'reporté',
		'reportés',
		'rappel',
		'snoozed'
	])('says what is not available yet: %s', (value) =>
		fails(`est:${value}`, { code: 'not_available', value })
	);
});

describe('the days', () => {
	it.each([
		['2026-01-05', '2026-01-05'],
		['05/01/2026', '2026-01-05'],
		['5/1/26', '2026-01-05'],
		['05/01', '2026-01-05'],
		// Today is still of this year, tomorrow of the last one.
		['10/01', '2026-01-10'],
		['11/01', '2025-01-11'],
		['29/02', '2024-02-29']
	])('reads %s', (value, day) => {
		for (const name of ['après', 'apres', 'depuis', 'after'])
			typed(`${name}:${value}`, { period: { from: day, to: null } });
	});

	it('leaves out the day of avant', () => {
		typed('avant:01/01/2026', { period: { from: null, to: '2025-12-31' } });
		typed('before:01/03/2024', { period: { from: null, to: '2024-02-29' } });
	});

	it.each(['hier', '31/02', '2026-13-01', '1/2/3/4', '05-01-2026', '32/01/2026'])(
		'refuses %s',
		(value) => fails(`avant:${value}`, { code: 'not_a_day', value })
	);

	it('counts the last of the same operator', () => {
		typed('après:01/01 après:02/01', { period: { from: '2026-01-02', to: null } });
	});

	it('keeps the other bound of the chip, unless no day is left', () => {
		const both = filters({ period: { from: '2026-01-02', to: '2026-01-04' } });
		typed('après:03/01', { period: { from: '2026-01-03', to: '2026-01-04' } }, both);
		typed('après:05/01', { period: { from: '2026-01-05', to: null } }, both);
		typed('avant:02/01', { period: { from: null, to: '2026-01-01' } }, both);
	});

	it('replaces a relative period', () => {
		typed(
			'après:03/01',
			{ period: { from: '2026-01-03', to: null } },
			filters({ period: { last: '7d' } })
		);
	});

	it('takes one day, and refuses two bounds without one', () => {
		typed('après:03/01 avant:04/01', { period: { from: '2026-01-03', to: '2026-01-03' } });
		fails('après:03/01 avant:03/01', { code: 'no_day_between' });
	});
});

describe('the chips already there', () => {
	it('are added to, never twice', () => {
		const some = filters({
			tags: ['work'],
			from: ['edf'],
			text: ['a'],
			states: ['unread'],
			accounts: [1]
		});
		typed(
			'tag:work tag:spam de:edf de:gdf a est:unread compte:ann',
			{ tags: ['work', 'spam'], from: ['edf', 'gdf'], accounts: [1, 2] },
			some
		);
	});

	it('are the same text whatever the case and accents', () => {
		typed('RELEVE', {}, filters({ text: ['relevé'] }));
	});
});

describe('where it searches', () => {
	it('goes from Inbox alone to everywhere at the first text or sender', () => {
		typed('facture', { text: ['facture'], places: [] });
		typed('de:edf', { from: ['edf'], places: [] });
		typed('facture', { text: ['facture'] }, filters({ places: ['inbox', 'archive'] }));
		typed('facture', { text: ['facture'] }, filters({ places: ['trash'] }));
	});

	it('keeps an Inbox chosen again', () => {
		typed('edf', { text: ['a', 'edf'] }, filters({ text: ['a'] }));
		typed('edf', { text: ['edf'] }, filters({ sender: 'news@example.com' }));
	});

	it('does not change for another operator', () => {
		typed('est:non-lu', { states: ['unread'] });
	});

	it('is the place typed, instead of Inbox alone', () => {
		typed('dossier:réception facture', { text: ['facture'], places: ['inbox'] });
		typed('dossier:corbeille facture', { text: ['facture'], places: ['trash'] });
		typed('in:inbox in:trash', { places: ['inbox', 'trash'] });
	});

	it('widens with the places already chosen', () => {
		typed('in:trash', { places: ['junk', 'trash'] }, filters({ places: ['junk'] }));
		typed('in:trash', { places: ['trash'] }, filters({ places: [] }));
		const folder = { account: 2, path: 'Clients/Acme' };
		typed(
			'in:clients/acme in:factures/énergie',
			{ folders: [folder, { account: 1, path: 'Factures/Énergie' }] },
			filters({ places: [], folders: [folder] })
		);
	});
});

describe('the errors', () => {
	it.each<[string, SearchError]>([
		['de:', { code: 'no_value', operator: 'de' }],
		['de: amazon', { code: 'no_value', operator: 'de' }],
		['Étiquette:""', { code: 'no_value', operator: 'Étiquette' }],
		['est:bidule', { code: 'unknown_state', value: 'bidule' }],
		['tag:bidule', { code: 'unknown_tag', value: 'bidule' }],
		['compte:bidule', { code: 'unknown_account', value: 'bidule' }],
		['-de:amazon', { code: 'exclusion', operator: 'de' }],
		['&', { code: 'no_word' }],
		['de:&', { code: 'no_word' }],
		['a'.repeat(201), { code: 'too_long' }],
		[`de:${'a'.repeat(201)}`, { code: 'too_long' }]
	])('%s', (line, error) => fails(line, error));

	it('change nothing, whatever the rest of the line', () => {
		fails('facture de:edf avant:hier', { code: 'not_a_day', value: 'hier' });
	});

	it('come with the eleventh of a kind', () => {
		const ten = Array.from({ length: 10 }, (_, at) => `word${at}`);
		fails('other', { code: 'too_many' }, filters({ text: ten }));
		fails('de:other', { code: 'too_many' }, filters({ from: ten }));
		typed('word3', {}, filters({ text: ten }));
	});

	it('say what is not loaded, only when it is needed', () => {
		const nothing: Known = { tags: null, accounts: null, folders: null };
		fails('tag:work', { code: 'not_loaded', what: 'tags' }, START, nothing);
		fails('compte:ann', { code: 'not_loaded', what: 'accounts' }, START, nothing);
		fails('dossier:x', { code: 'not_loaded', what: 'folders' }, START, nothing);
		expect(apply('tag:none in:trash facture', START, nothing)).toMatchObject({ places: ['trash'] });
	});

	it('are told in the language of the screens, without the controls of direction', () => {
		const error: SearchError = { code: 'unknown_tag', value: 'a\u202eb' };
		expect(searchErrorText(error)).toBe('No tag is named “ab”.');
		locale.set('fr');
		expect(searchErrorText(error)).toBe("Aucune étiquette ne s'appelle « ab ».");
	});
});

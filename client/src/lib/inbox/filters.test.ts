import { describe, expect, it } from 'vitest';
import {
	chipsOf,
	folderTree,
	hidesSpam,
	isStarting,
	parseFilters,
	START,
	startOfDay,
	toQuery,
	toSearch,
	typedDay,
	withState,
	type Chip,
	type Filters,
	tagSearch
} from './filters';

const parse = (search: string) => parseFilters(new URLSearchParams(search));
const filters = (change: Partial<Filters>): Filters => ({ ...START, ...change });
const kinds = (of: Filters) => chipsOf(of).map((chip) => chip.kind);
const chip = (of: Filters, kind: Chip['kind']) => chipsOf(of).find((one) => one.kind === kind)!;
const noon = new Date(2026, 11, 27, 12, 0);

describe('the texts searched', () => {
	const searched = filters({ text: ['facture edf', "d'août"], from: ['agency', 'Jean Dupont'] });

	it('live in the URL, apart from the dates', () => {
		expect(toSearch(searched)).toBe('?q=facture+edf&q=d%27ao%C3%BBt&by=agency&by=Jean+Dupont');
		expect(parse(toSearch(searched))).toEqual(searched);
		expect(parse('?from=2026-12-01&by=agency').from).toEqual(['agency']);
	});

	it('are ignored when the server would refuse them', () => {
		expect(parse(`?q=%26&q=&q=+&q=${'a'.repeat(201)}&by=-`)).toEqual(START);
		expect(parse(`?q=${'é'.repeat(200)}`).text).toEqual(['é'.repeat(200)]);
		const many = Array.from({ length: 11 }, (_, at) => `q=word${at}`).join('&');
		expect(parse(`?${many}`).text).toHaveLength(10);
	});

	it('are trimmed, and each kept once', () => {
		expect(parse('?q=+a++b+&q=a+b&by=x&by=x')).toEqual(filters({ text: ['a b'], from: ['x'] }));
	});

	it('are asked to the server', () => {
		expect(toQuery(searched, noon)).toMatchObject({
			text: ['facture edf', "d'août"],
			from: ['agency', 'Jean Dupont']
		});
		expect(toQuery(START, noon)).not.toHaveProperty('text');
		expect(toQuery(START, noon)).not.toHaveProperty('from');
	});

	it('are one chip each, removed one by one', () => {
		expect(kinds(searched)).toEqual(['place', 'spam_hidden', 'from', 'from', 'text', 'text']);
		expect(chip(searched, 'text').without).toEqual({ ...searched, text: ["d'août"] });
		expect(chip(searched, 'from').without).toEqual({ ...searched, from: ['Jean Dupont'] });
		expect(isStarting(chip(searched, 'text'))).toBe(false);
	});
});

describe('the URL', () => {
	it('is empty for the two starting chips', () => {
		expect(toSearch(START)).toBe('');
		expect(parse('')).toEqual(START);
	});

	it.each<[string, Partial<Filters>]>([
		['?in=everywhere', { places: [] }],
		['?in=inbox&in=archive', { places: ['inbox', 'archive'] }],
		['?in=trash', { places: ['trash'] }],
		['?folder=3%3AClients%2FAcme', { folders: [{ account: 3, path: 'Clients/Acme' }] }],
		[
			'?in=folders&folder=3%3A%C3%89t%C3%A9%3A+100%25',
			{ places: [], folders: [{ account: 3, path: 'Été: 100%' }] }
		],
		['?is=unread&is=gone', { states: ['unread', 'gone'] }],
		['?is=phishing&is=tagged&is=sort_failed', { states: ['phishing', 'tagged', 'sort_failed'] }],
		['?tag=work&tag=none&untagged=1', { tags: ['work', 'none'], untagged: true }],
		['?account=2&account=5', { accounts: [2, 5] }],
		['?sender=news%2Ba%40example.com', { sender: 'news+a@example.com' }],
		['?statistics=counted', { statistics: 'counted' }],
		['?statistics=left-out', { statistics: 'left-out' }],
		['?date=2d', { period: { last: '2d' } }],
		['?date=7d', { period: { last: '7d' } }],
		['?from=2026-12-01', { period: { from: '2026-12-01', to: null } }],
		['?from=2026-12-01&to=2026-12-24', { period: { from: '2026-12-01', to: '2026-12-24' } }],
		['?spam=shown', { spamHidden: false }]
	])('%s is read and written back', (search, change) => {
		expect(parse(search)).toEqual(filters(change));
		expect(toSearch(filters(change))).toBe(search);
	});

	it.each([
		'in=nowhere',
		'folder=Clients',
		'folder=0:Clients',
		'folder=3:',
		'folder=3:a//b',
		'is=starred',
		'tag=',
		'tag=Not a key',
		'tag=a--b',
		'tag=unknown',
		'untagged=true',
		'account=abc',
		'account=-1',
		'statistics=',
		'statistics=all',
		'statistics=Counted',
		'sender=',
		'sender=nobody',
		'sender=a@b@example.com',
		'sender=a b@example.com',
		'date=toString',
		'from=2026-02-31',
		'to=yesterday',
		'spam=1',
		'unknown=1'
	])('%s is ignored', (search) => {
		expect(parse(search)).toEqual(START);
	});

	it('keeps what is valid beside what is not, and once', () => {
		expect(parse('in=trash&in=nowhere&tag=work&tag=work&account=x&account=2')).toEqual(
			filters({ places: ['trash'], tags: ['work'], accounts: [2] })
		);
		expect(parse('folder=3:A&folder=3:A&folder=4:A').folders).toHaveLength(2);
	});

	it('knows how long the key of a tag may be', () => {
		const longest = 'a'.repeat(30);
		expect(parse(`?tag=${longest}&tag=${longest}a`).tags).toEqual([longest]);
	});

	it('prefers a relative date to chosen ones', () => {
		expect(parse('?date=7d&from=2026-12-01').period).toEqual({ last: '7d' });
	});

	it('puts a reversed period in order', () => {
		expect(parse('from=2026-12-24&to=2026-12-01').period).toEqual({
			from: '2026-12-01',
			to: '2026-12-24'
		});
	});
});

describe('the query', () => {
	it('asks for the inbox without spam at first', () => {
		expect(toQuery(START, noon)).toEqual({ location: ['inbox'], hide_spam: true });
	});

	it('names no place for everywhere', () => {
		expect(toQuery(filters({ places: [] }), noon)).toEqual({ hide_spam: true });
	});

	it('carries every filter', () => {
		const all = filters({
			places: ['inbox', 'sent'],
			folders: [{ account: 3, path: 'Clients/Acme' }],
			states: ['unread', 'locked', 'muted', 'gone', 'phishing', 'tagged', 'sort_failed'],
			tags: ['work'],
			untagged: true,
			accounts: [2],
			spamHidden: false
		});
		expect(toQuery(all, noon)).toEqual({
			location: ['inbox', 'sent'],
			folder: ['3:Clients/Acme'],
			unread: true,
			locked: true,
			muted: true,
			gone: true,
			phishing: true,
			tagged: true,
			sort_failed: true,
			tag: ['work'],
			untagged: true,
			account_id: [2]
		});
	});

	it.each([
		['today', new Date(2026, 11, 27)],
		['2d', new Date(2026, 11, 26)],
		['7d', new Date(2026, 11, 21)],
		['30d', new Date(2026, 10, 28)]
	] as const)('%s starts at a midnight of the device', (last, since) => {
		expect(toQuery(filters({ period: { last } }), noon).since).toBe(since.toISOString());
	});

	it('includes the last day of a period', () => {
		const period = { from: '2026-12-01', to: '2026-12-31' };
		expect(toQuery(filters({ period }), noon)).toMatchObject({
			since: new Date(2026, 11, 1).toISOString(),
			until: new Date(2027, 0, 1).toISOString()
		});
		expect(toQuery(filters({ period: { from: null, to: '2026-12-31' } }), noon).since).toBe(
			undefined
		);
	});

	it('has no day that does not exist', () => {
		expect(startOfDay('0026-01-01')).toBeNull();
		expect(startOfDay('2026-02-29')).toBeNull();
		expect(startOfDay('2028-02-29')).toEqual(new Date(2028, 1, 29));
	});
});

describe('the chips', () => {
	it('are Inbox and Spam hidden at first', () => {
		expect(kinds(START)).toEqual(['place', 'spam_hidden']);
	});

	it('turn into Everywhere, which has no cross, once Inbox is removed', () => {
		const everywhere = chip(START, 'place').without!;
		expect(kinds(everywhere)).toEqual(['everywhere', 'spam_hidden']);
		expect(chip(everywhere, 'everywhere').without).toBeNull();
	});

	it('keep a folder as the scope once Inbox is removed', () => {
		const both = filters({ folders: [{ account: 3, path: 'Clients' }] });
		expect(kinds(both)).toEqual(['place', 'folder', 'spam_hidden']);
		expect(kinds(chip(both, 'place').without!)).toEqual(['folder', 'spam_hidden']);
	});

	it.each<Partial<Filters>>([
		{ places: ['inbox', 'junk'] },
		{ tags: ['spam'] },
		{ states: ['phishing'] }
	])('show spam while %j asks for it, and hide it again after', (change) => {
		const asked = filters(change);
		expect(hidesSpam(asked)).toBe(false);
		expect(kinds(asked)).not.toContain('spam_hidden');
		const last = chipsOf(asked).at(-1)!.without!;
		expect(hidesSpam(last)).toBe(true);
	});

	it('leave Spam hidden out for good once removed', () => {
		const shown = chip(START, 'spam_hidden').without!;
		expect(kinds(shown)).toEqual(['place']);
		expect(hidesSpam({ ...shown, tags: [] })).toBe(false);
	});

	it('tell those that are there from the start from those the user added', () => {
		const all = filters({
			places: ['inbox', 'archive'],
			folders: [{ account: 3, path: 'Clients' }],
			states: ['unread'],
			tags: ['work'],
			untagged: true,
			accounts: [2],
			sender: 'news@example.com',
			period: { last: '7d' }
		});
		const starting = chipsOf(all).filter(isStarting);
		expect(starting).toMatchObject([{ kind: 'place', place: 'inbox' }, { kind: 'spam_hidden' }]);
	});

	it('each remove what they say, and nothing else', () => {
		const all = filters({
			places: ['inbox', 'sent'],
			folders: [{ account: 3, path: 'A' }],
			states: ['unread', 'locked'],
			tags: ['work', 'personal'],
			untagged: true,
			accounts: [2, 5],
			statistics: 'left-out',
			period: { last: '7d' }
		});
		const chips = chipsOf(all);
		expect(chips).toHaveLength(13);
		for (const one of chips) {
			const left = chipsOf(one.without!);
			expect(left).toHaveLength(12);
			const same = (other: Chip) =>
				JSON.stringify({ ...other, without: 0 }) === JSON.stringify({ ...one, without: 0 });
			expect(left.some(same)).toBe(false);
		}
	});
});

describe('the folder tree', () => {
	it('puts a parent before its subfolders, even one that holds no mail', () => {
		expect(
			folderTree(['Work/Beta', 'Archive 10', 'Work/Acme/2026', 'Archive 2', 'Work-old'])
		).toEqual([
			{ path: 'Archive 2', name: 'Archive 2', depth: 0 },
			{ path: 'Archive 10', name: 'Archive 10', depth: 0 },
			{ path: 'Work', name: 'Work', depth: 0 },
			{ path: 'Work/Acme', name: 'Acme', depth: 1 },
			{ path: 'Work/Acme/2026', name: '2026', depth: 2 },
			{ path: 'Work/Beta', name: 'Beta', depth: 1 },
			{ path: 'Work-old', name: 'Work-old', depth: 0 }
		]);
	});

	it('has one order for names that differ only by their case or accents', () => {
		const paths = ['Énergie', 'energie', 'Energie'];
		const order = folderTree(paths).map((node) => node.path);
		expect(folderTree([...paths].reverse()).map((node) => node.path)).toEqual(order);
	});
});

it('asks for a sender whatever the case, with a chip that can go', () => {
	const of = parse('sender=%20News@Example.com%20');
	expect(of.sender).toBe('news@example.com');
	expect(toQuery(of, noon)).toMatchObject({ sender: 'news@example.com' });
	expect(chip(of, 'sender').without).toEqual(START);
	expect(toQuery(START, noon)).not.toHaveProperty('sender');
});

it.each([
	['counted', false],
	['left-out', true]
] as const)('asks for the mails %s, with a chip that can go', (statistics, left_out) => {
	const of = filters({ statistics });
	expect(toQuery(of, noon)).toMatchObject({ left_out });
	expect(chip(of, 'statistics')).toMatchObject({ statistics, without: START });
	expect(isStarting(chip(of, 'statistics'))).toBe(false);
	expect(toQuery(START, noon)).not.toHaveProperty('left_out');
});

describe('tagSearch', () => {
	const query = (key: string) =>
		toQuery(parseFilters(new URLSearchParams(tagSearch(key))), new Date());

	it('asks for the tag everywhere, its phishing included', () => {
		expect(query('invoices')).toEqual({ tag: ['invoices'] });
	});

	it('looks for spam in the junk too', () => {
		expect(query('spam')).toEqual({ tag: ['spam'], location: ['inbox', 'archive', 'junk'] });
	});
});

describe('to reply and waiting', () => {
	it('exclude each other', () => {
		const reply = withState(filters({ states: ['unread'] }), 'to_reply', true);
		expect(reply).toEqual(filters({ states: ['unread', 'to_reply'] }));
		const waiting = withState(reply, 'waiting', true);
		expect(waiting).toEqual(filters({ places: [], states: ['unread', 'waiting'] }));
		expect(withState(waiting, 'to_reply', true).states).toEqual(['unread', 'to_reply']);
		expect(withState(waiting, 'waiting', false).states).toEqual(['unread']);
	});

	it.each([
		['an archive', filters({ places: ['archive'] })],
		['a folder', filters({ folders: [{ account: 1, path: 'Home' }] })]
	])('waiting keeps the places when there is %s', (_, from) => {
		const { places, folders } = withState(from, 'waiting', true);
		expect({ places, folders }).toEqual({ places: from.places, folders: from.folders });
	});

	it('live in the URL, one of the two only', () => {
		const waiting = filters({ places: [], states: ['waiting'] });
		expect(toSearch(waiting)).toBe('?in=everywhere&is=waiting');
		expect(parse('?in=everywhere&is=waiting')).toEqual(waiting);
		expect(parse('?is=waiting&is=to_reply&is=unread').states).toEqual(['unread', 'to_reply']);
	});

	it('are asked to the server', () => {
		expect(toQuery(filters({ states: ['to_reply'] }), noon)).toMatchObject({ to_reply: true });
		expect(toQuery(filters({ states: ['waiting'] }), noon)).toMatchObject({ waiting: true });
	});
});

describe('a day typed in a date field', () => {
	const chosen = { from: null, to: '2026-03-10' };

	it('is taken once it makes sense', () => {
		expect(typedDay(chosen, 'from', '2026-03-01', false)).toEqual({
			from: '2026-03-01',
			to: '2026-03-10'
		});
		expect(typedDay(chosen, 'to', '2026-03-10', false)).toBe('same');
	});

	it.each(['0202-03-01', '2026-03-11', ''])('waits with %o until the field is left', (day) => {
		const end = day === '' ? 'to' : 'from';
		expect(typedDay(chosen, end, day, false)).toBe('wait');
	});

	it('then drops a year still being typed, keeps the rest', () => {
		expect(typedDay(chosen, 'from', '0202-03-01', true)).toBe('revert');
		expect(typedDay(chosen, 'from', '2026-03-11', true)).toEqual({
			from: '2026-03-11',
			to: '2026-03-10'
		});
		expect(typedDay(chosen, 'to', '', true)).toEqual({ from: null, to: null });
	});
});

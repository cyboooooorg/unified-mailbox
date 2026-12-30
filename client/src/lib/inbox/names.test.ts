import { expect, it } from 'vitest';
import type { components } from '../api/schema';
import type { Chip } from './filters';
import { chipName, periodName, tagName } from './names';

type Schemas = components['schemas'];

const tag = (key: string, name: string | null) => ({ key, name }) as Schemas['TagDto'];
const account = (id: number, email: string) => ({ id, email }) as Schemas['AccountDto'];

it.each([
	['the name the user gave', 'work', [tag('work', 'Office')], 'Office'],
	['the default name', 'work', [tag('work', null)], 'Work'],
	['the key of a tag that is gone', 'garden', [], 'garden'],
	// Not a property every object has.
	['a key like any other', 'constructor', [], 'constructor']
])('names a tag by %s', (_, key, tags, name) => {
	expect(tagName(key, tags)).toBe(name);
});

it.each([
	['phishing', 'Phishing'],
	['tagged', 'Sorted'],
	['sort_failed', 'Could not be sorted']
] as const)('names the state %s', (state, name) => {
	const chip = { kind: 'state', state, without: null } as unknown as Chip;
	expect(chipName(chip, { tags: [], accounts: [], language: 'en' })).toBe(name);
});

it('names a period', () => {
	expect(periodName({ last: '2d' }, 'en')).toBe('Since yesterday');
	const name = (from: string | null, to: string | null) => periodName({ from, to }, 'en');
	const day = name('2026-12-24', '2026-12-24');
	expect(day).toContain('24');
	expect(day).not.toContain('–');
	expect(name('2026-12-24', null)).toBe(`Since ${day}`);
	expect(name(null, '2026-12-24')).toBe(`Until ${day}`);
	expect(name('2026-12-24', '2026-12-25')).toMatch(/24.* – .*25/);
});

it('names the account of a folder only when there are several', () => {
	const chip = { kind: 'folder', folder: { account: 1, path: 'Home' }, without: null } as const;
	const known = { tags: [], language: 'en' as const };
	const one = [account(1, 'ann@example.com')];
	expect(chipName(chip, { ...known, accounts: one })).toBe('Home');
	expect(chipName(chip, { ...known, accounts: [...one, account(2, 'ann@example.org')] })).toBe(
		'Home (ann@example.com)'
	);
});

it('names a sender without what turns the text around', () => {
	const chip = { kind: 'sender' as const, address: 'news\u202e@example.com', without: null };
	expect(chipName(chip, { tags: [], accounts: [], language: 'en' })).toBe('From news@example.com');
});

it('names a search without what turns the text around', () => {
	const known = { tags: [], accounts: [], language: 'en' as const };
	expect(chipName({ kind: 'from', text: 'a\u202eb', without: null }, known)).toBe('From ab');
	expect(chipName({ kind: 'text', text: 'a\u202eb', without: null }, known)).toBe('“ab”');
});

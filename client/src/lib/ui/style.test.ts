import { readdirSync, readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';

// What the style document (2026-12-24-ui-style-design.md) fixes, and the screens drifted from.
const root = new URL('../../', import.meta.url);
const files = readdirSync(root, { recursive: true, encoding: 'utf8' })
	.filter((file) => /\.(svelte|css)$/.test(file))
	.map((file) => ({ file, text: readFileSync(new URL(file, root), 'utf8') }));

/** Each match of `pattern` whose first group is not allowed, as "file: match". */
function strays(pattern: RegExp, allowed: (value: string) => boolean): string[] {
	return files.flatMap(({ file, text }) =>
		[...text.matchAll(pattern)]
			.filter((match) => !allowed(match[1]))
			.map((match) => `${file}: ${match[0].trim()}`)
	);
}

const source = (file: string) => files.find((one) => one.file === file)!.text;

describe('the style document', () => {
	it('has 400, 600 and 700 as weights, and 750 for the sentence of Home alone', () => {
		const weights = /font-weight:\s*([^;]+);/g;
		const usual = (weight: string) => ['400', '600', '700'].includes(weight);
		expect(strays(weights, usual)).toEqual(['lib/home/Home.svelte: font-weight: 750;']);
		expect(source('lib/home/Home.svelte')).toMatch(/\sh1 \{[^}]*font-weight: 750;/);
	});

	it('has icons of 19 px, and of 15 px in a line', () => {
		const sizes = files.flatMap(({ file, text }) => {
			const names = [...text.matchAll(/import (\w+) from '@lucide\/svelte/g)].map(
				([, name]) => name
			);
			const tags = text.matchAll(new RegExp(`<(?:${[...names, 'Icon'].join('|')})\\s[^>]*>`, 'g'));
			return [...tags].map(([tag]) => ({ file, tag, size: /size=\{(\d+)\}/.exec(tag)?.[1] }));
		});
		expect(sizes.length).toBeGreaterThan(20);
		expect(sizes.filter(({ size }) => size !== '15' && size !== '19')).toEqual([]);
		const small = sizes.filter(({ size }) => size === '15').map(({ file }) => file);
		expect([...new Set(small)].sort()).toEqual([
			'lib/inbox/MailRow.svelte',
			'lib/reader/Conversation.svelte',
			'lib/reader/Facts.svelte',
			'lib/reader/TagMenu.svelte',
			'lib/ui/Chip.svelte'
		]);
	});

	it('has spacing in steps of 2 px', () => {
		const spacing =
			/(?:^|[\s;{])(?:gap|(?:row|column)-gap|(?:margin|padding)[a-z-]*|--row-y):([^;]+);/g;
		const even = (value: string) =>
			[...value.matchAll(/([\d.]+)(rem|px)/g)].every(([length, number, unit]) =>
				// A hairline, and the width of an icon.
				['1px', '19px'].includes(length)
					? true
					: (Number(number) * (unit === 'rem' ? 16 : 1)) % 2 === 0
			);
		expect(strays(spacing, even)).toEqual([]);
	});

	// The chip has its own test, on what the browser draws.
	it.each([
		['ui/Button', 'button'],
		['ui/Checkbox', ''],
		['ui/RadioGroup', 'label'],
		['ui/SearchField', '.field'],
		['ui/Select', ''],
		['ui/TextField', ''],
		['home/Home', '.tags a']
	])('draws the border of a control with --mute: %s', (name, selector) => {
		const text = source(`lib/${name}.svelte`);
		const start = selector && text.indexOf(`\n\t${selector} {`);
		expect(start).not.toBe(-1);
		const rule = selector ? text.slice(Number(start), text.indexOf('}', Number(start))) : text;
		expect(rule).toContain('border: 1px solid var(--mute);');
		expect(rule).not.toContain('var(--line)');
	});
});

import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';

const css = readFileSync(new URL('./tokens.css', import.meta.url), 'utf8');
const script = readFileSync(new URL('../../../static/theme.js', import.meta.url), 'utf8');

const NAMES = [
	'--bg',
	'--ink',
	'--mute',
	'--line',
	'--accent',
	'--on-accent',
	'--sel',
	'--hl',
	'--on-hl',
	'--danger'
] as const;
type Colors = Record<(typeof NAMES)[number], string>;

// Copied from the "Tokens" table of the spec (2026-12-24-ui-style-design.md).
const SPEC: [palette: string, mode: string, values: string][] = [
	[
		'highlighter',
		'light',
		'#ffffff #17171a #62626b #e4e4e8 #17171a #ffffff #f2f2f5 #ffe14d #17171a #9b1c1c'
	],
	[
		'highlighter',
		'dark',
		'#17171a #f2f2f5 #a5a5af #303036 #f2f2f5 #17171a #26262b #ffe14d #17171a #ff7a70'
	],
	[
		'ledger',
		'light',
		'#ffffff #13201b #52635b #d3ddd8 #0a6a4c #ffffff #eaf4ef #b9ead2 #0b2a1e #9b1c1c'
	],
	[
		'ledger',
		'dark',
		'#101614 #e6eeea #9aaca3 #2a3631 #5fcba2 #08130f #1b2c25 #7fdcb7 #08130f #ff7a70'
	],
	[
		'indigo',
		'light',
		'#ffffff #1a2140 #58607f #d9deec #3b4cc8 #ffffff #eef0fc #ccd3ff #1a2140 #9b1c1c'
	],
	[
		'indigo',
		'dark',
		'#14172c #e8ebfa #a2aac9 #2d3458 #a0acff #12152a #242a50 #b4bdff #12152a #ff7a70'
	]
];

/** The variables of the rule written for one palette and mode. */
function colors(palette: string, mode: string): Colors {
	const selector = `[data-palette='${palette}'][data-mode='${mode}']`;
	const start = css.indexOf(`${selector} {`);
	const body = start === -1 ? '' : css.slice(css.indexOf('{', start) + 1, css.indexOf('}', start));
	const found = [...body.matchAll(/(--[a-z-]+):\s*(#[0-9a-f]{6});/g)];
	return Object.fromEntries(found.map(([, name, value]) => [name, value])) as Colors;
}

function luminance(hex: string): number {
	const [r, g, b] = [1, 3, 5].map((at) => {
		const channel = parseInt(hex.slice(at, at + 2), 16) / 255;
		return channel <= 0.04045 ? channel / 12.92 : ((channel + 0.055) / 1.055) ** 2.4;
	});
	return 0.2126 * r + 0.7152 * g + 0.0722 * b;
}

function contrast(one: string, other: string): number {
	const [dark, light] = [luminance(one), luminance(other)].sort((a, b) => a - b);
	return (light + 0.05) / (dark + 0.05);
}

describe.each(SPEC)('%s, %s', (palette, mode, values) => {
	const expected = values.split(' ');

	it('has the colours of the spec', () => {
		expect(colors(palette, mode)).toEqual(
			Object.fromEntries(NAMES.map((name, index) => [name, expected[index]]))
		);
	});

	it('has the same background in theme.js', () => {
		const row = script.match(new RegExp(`${palette}: \\{([^}]*)\\}`))?.[1] ?? '';
		expect(row).toContain(`${mode}: '${expected[0]}'`);
	});

	it.each([
		['--ink', '--bg'],
		['--ink', '--sel'],
		['--mute', '--bg'],
		['--mute', '--sel'],
		['--danger', '--bg'],
		['--danger', '--sel'],
		['--on-accent', '--accent'],
		['--on-hl', '--hl']
	] as const)('%s is readable on %s', (text, background) => {
		const tokens = colors(palette, mode);
		expect(contrast(tokens[text], tokens[background])).toBeGreaterThanOrEqual(4.5);
	});
});

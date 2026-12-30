import { describe, expect, it } from 'vitest';
import { isolated, withoutBidi } from './bidi';

describe('withoutBidi', () => {
	it.each([
		0x061c, 0x200e, 0x200f, 0x202a, 0x202b, 0x202c, 0x202d, 0x202e, 0x2066, 0x2067, 0x2068, 0x2069
	])('drops U+%i, wherever it is', (code) => {
		const mark = String.fromCodePoint(code);
		expect(withoutBidi(`${mark}ab${mark}c${mark}`)).toBe('abc');
	});

	it('keeps the rest, the right-to-left letters and the joiners included', () => {
		const text = 'Ann דנה ליאור 👩‍💻 <ann@example.com>';
		expect(withoutBidi(text)).toBe(text);
	});

	it('takes what is absent for empty', () => {
		expect([withoutBidi(null), withoutBidi(undefined)]).toEqual(['', '']);
	});
});

it('keeps a name apart in a sentence, without its own controls', () => {
	expect(isolated('a\u202eb')).toBe('\u2068ab\u2069');
});

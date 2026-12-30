import { afterEach, describe, expect, it, vi } from 'vitest';
import {
	formatCost,
	formatMoment,
	formatMonth,
	formatPart,
	formatShare,
	modelName
} from './format';

/** Intl separates with spaces that do not break. */
const plain = (text: string) => text.replace(/[\u00a0\u202f]/g, ' ');

it.each([
	['claude-haiku-5-5', 'Claude Haiku 5.5'],
	['claude-sonnet-5', 'Claude Sonnet 5'],
	['claude-haiku-4-5-20251001', 'Claude Haiku 4.5'],
	['claude-sonnet-4-20250514', 'Claude Sonnet 4'],
	['invented-model', 'invented-model']
])('the model %s is named %s', (model, name) => {
	expect(modelName(model)).toBe(name);
});

it.each([
	[0, '$0.00'],
	[1, '< $0.001'],
	[42_400_000, '$0.042'],
	[1_000_000_000, '$1.00'],
	[1_234_500_000_000, '$1,234.50']
])('%s nanodollars are %s', (nanodollars, cost) => {
	expect(formatCost(nanodollars, 'en')).toBe(cost);
});

it('writes dollars in French', () => {
	expect(plain(formatCost(1_240_000_000, 'fr'))).toBe('1,24 $US');
});

it.each([
	[0, '0%'],
	[0.29, '29%'],
	[0.999, '99%'],
	[1, '100%'],
	[1.02, '102%']
])('a share of %s is %s', (share, percent) => {
	expect(formatShare(share, 'en')).toBe(percent);
});

afterEach(() => vi.unstubAllEnvs());

it('names a month of UTC, wherever the device is', () => {
	// Still in November there when December starts.
	vi.stubEnv('TZ', 'America/New_York');
	expect(new Date(2026, 11, 1).getTimezoneOffset()).toBe(300);
	expect(formatMonth('2026-12', 'en')).toBe('December 2026');
	expect(formatMonth('2026-12', 'fr')).toBe('décembre 2026');
});

describe('a moment', () => {
	const now = new Date(2026, 11, 29, 9, 0);
	it('is an hour today, and has its day otherwise', () => {
		const at = (day: number) => new Date(2026, 11, day, 12, 30).toISOString();
		expect(formatMoment(at(29), now, 'fr')).toBe('12:30');
		expect(formatMoment(at(31), now, 'fr')).toMatch(/^jeudi 31 décembre.* 12:30$/);
	});
});

describe('the part of a tag', () => {
	it('is rounded', () => {
		expect(formatPart(50, 176, 'en')).toBe('28%');
		expect(plain(formatPart(50, 176, 'fr'))).toBe('28 %');
		expect(formatPart(4, 4, 'en')).toBe('100%');
	});

	it('is never nothing for a mail, nor all while there are others', () => {
		expect(formatPart(1, 400, 'en')).toBe('< 1%');
		expect(plain(formatPart(1, 400, 'fr'))).toBe('< 1 %');
		expect(formatPart(1, 200, 'en')).toBe('1%');
		expect(formatPart(399, 400, 'en')).toBe('99%');
	});
});

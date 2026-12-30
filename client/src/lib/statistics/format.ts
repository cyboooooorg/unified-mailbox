import type { Language } from '../i18n/locale.svelte';
import { startOfDay } from '../inbox/filters';

/** `claude-haiku-5-5` is Claude Haiku 5.5. Any other form is shown as it is. */
export function modelName(model: string): string {
	const parts = /^claude-([a-z]+)-(\d+)(?:-(\d{1,2}))?(?:-\d{8})?$/.exec(model);
	if (!parts) return model;
	const [, family, major, minor] = parts;
	const version = minor === undefined ? major : `${major}.${minor}`;
	return `Claude ${family[0].toUpperCase()}${family.slice(1)} ${version}`;
}

const NANO = 1e9;
/** The least amount that three decimals can tell. */
const LEAST = 0.001;

/** Dollars, with three decimals under one: a mail costs less than a cent. */
export function formatCost(nanodollars: number, language: Language): string {
	const dollars = nanodollars / NANO;
	const small = dollars > 0 && dollars < 1;
	const format = new Intl.NumberFormat(language, {
		style: 'currency',
		currency: 'USD',
		minimumFractionDigits: small ? 3 : 2,
		maximumFractionDigits: small ? 3 : 2
	});
	return small && dollars < LEAST ? `< ${format.format(LEAST)}` : format.format(dollars);
}

/** Rounded down: 100 % is said once it is reached. */
export function formatShare(share: number, language: Language): string {
	// 0.29 * 100 is 28.999…
	const percent = Math.floor(Math.round(share * 1e6) / 1e4) / 100;
	return new Intl.NumberFormat(language, { style: 'percent' }).format(percent);
}

/** Rounded; a part is never said to be nothing, nor all. */
export function formatPart(count: number, total: number, language: Language): string {
	const format = (percent: number) =>
		new Intl.NumberFormat(language, { style: 'percent' }).format(percent / 100);
	const percent = Math.round((count / total) * 100);
	if (percent === 0) return `< ${format(1)}`;
	return format(count < total ? Math.min(percent, 99) : percent);
}

/** `2026-12`, a month in UTC. */
export function formatMonth(month: string, language: Language): string {
	return new Intl.DateTimeFormat(language, {
		month: 'long',
		year: 'numeric',
		timeZone: 'UTC'
	}).format(new Date(`${month}-01T00:00:00Z`));
}

const day = (value: string, language: Language, options: Intl.DateTimeFormatOptions) =>
	new Intl.DateTimeFormat(language, options).format(startOfDay(value)!);

export const shortDay = (value: string, language: Language) =>
	day(value, language, { weekday: 'short' });

export const longDay = (value: string, language: Language) =>
	day(value, language, { weekday: 'long', day: 'numeric', month: 'long' });

/** The hour, with the day unless it is today. */
export function formatMoment(value: string, now: Date, language: Language): string {
	const at = new Date(value);
	const today = at.toDateString() === now.toDateString();
	return new Intl.DateTimeFormat(language, {
		...(today ? {} : { weekday: 'long', day: 'numeric', month: 'long' }),
		hour: '2-digit',
		minute: '2-digit'
	}).format(at);
}

import type { Language } from '../i18n/locale.svelte';

const midnight = (date: Date) => new Date(date.getFullYear(), date.getMonth(), date.getDate());

/** When a mail arrived, as short as it stays clear: the hour, the day, the date, then the year. */
export function formatMailTime(value: string, now: Date, language: Language): string {
	const date = new Date(value);
	const format = (options: Intl.DateTimeFormatOptions) =>
		new Intl.DateTimeFormat(language, options).format(date);
	// Rounded: a day may last 23 or 25 hours.
	const days = Math.round((midnight(now).getTime() - midnight(date).getTime()) / 86_400_000);
	if (days === 0) return format({ hour: '2-digit', minute: '2-digit' });
	if (days > 0 && days < 7) return `${format({ weekday: 'short' })} ${date.getDate()}`;
	if (date.getFullYear() === now.getFullYear()) return format({ day: 'numeric', month: 'short' });
	return format({ day: 'numeric', month: 'short', year: 'numeric' });
}

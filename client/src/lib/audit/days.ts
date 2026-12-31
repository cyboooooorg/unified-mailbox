/** The entries by day of the device, newest first. */
import type { AuditEntry } from './log.svelte';

export interface Day {
	/** `YYYY-MM-DD`, the same as long as the day lasts, whatever its heading says. */
	key: string;
	named: 'today' | 'yesterday' | null;
	at: Date;
	entries: AuditEntry[];
}

const keyOf = (date: Date): string =>
	[date.getFullYear(), date.getMonth() + 1, date.getDate()]
		.map((part) => String(part).padStart(2, '0'))
		.join('-');

export function byDay(entries: AuditEntry[], now: Date): Day[] {
	const today = keyOf(now);
	// By the calendar: a day may last 23 or 25 hours.
	const yesterday = keyOf(new Date(now.getFullYear(), now.getMonth(), now.getDate() - 1));
	const days: Day[] = [];
	for (const entry of entries) {
		const at = new Date(entry.at);
		const key = keyOf(at);
		let day = days.at(-1);
		if (day?.key !== key) {
			const named = key === today ? 'today' : key === yesterday ? 'yesterday' : null;
			day = { key, named, at, entries: [] };
			days.push(day);
		}
		day.entries.push(entry);
	}
	return days;
}

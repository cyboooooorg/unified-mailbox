/** The entries by day of the device, in the order of the list. */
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
	// A day may come back: entries are in the order of their ids, and a write that waited
	// or a clock set back gives a later one an earlier time.
	const days = new Map<string, Day>();
	for (const entry of entries) {
		const at = new Date(entry.at);
		const key = keyOf(at);
		let day = days.get(key);
		if (!day) {
			const named = key === today ? 'today' : key === yesterday ? 'yesterday' : null;
			day = { key, named, at, entries: [] };
			days.set(key, day);
		}
		day.entries.push(entry);
	}
	return [...days.values()];
}

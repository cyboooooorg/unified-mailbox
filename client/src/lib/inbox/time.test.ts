import { expect, it } from 'vitest';
import { formatMailTime } from './time';

// Sunday 27 December 2026, on the clock of the device.
const now = new Date(2026, 11, 27, 15, 0);

it.each([
	['today', new Date(2026, 11, 27, 0, 5), '00:05'],
	['last night', new Date(2026, 11, 26, 23, 59), 'sam. 26'],
	['six days ago', new Date(2026, 11, 21, 9, 0), 'lun. 21'],
	['a week ago', new Date(2026, 11, 20, 23, 0), '20 déc.'],
	['another year', new Date(2025, 11, 27, 9, 0), '27 déc. 2025'],
	// A sender's clock may be ahead.
	['tomorrow', new Date(2026, 11, 28, 9, 0), '28 déc.']
])('%s', (_, date, text) => {
	expect(formatMailTime(date.toISOString(), now, 'fr')).toBe(text);
});

it('follows the language', () => {
	const morning = new Date(2026, 11, 27, 9, 5).toISOString();
	expect(formatMailTime(morning, now, 'en')).toMatch(/^09:05\sAM$/);
	expect(formatMailTime(new Date(2026, 11, 24).toISOString(), now, 'en')).toBe('Thu 24');
});

import { expect, it } from 'vitest';
import { together } from './load';

it('adds the days, most mails first, those without a tag last', () => {
	const day = (day: string, tags: { tag: string | null; count: number }[]) => ({
		day,
		counts: { total: tags.reduce((sum, { count }) => sum + count, 0), tags }
	});
	expect(
		together([
			day('2026-12-23', [
				{ tag: null, count: 5 },
				{ tag: 'work', count: 1 }
			]),
			day('2026-12-24', []),
			day('2026-12-25', [
				{ tag: 'work', count: 2 },
				{ tag: null, count: 1 },
				{ tag: 'personal', count: 3 },
				{ tag: 'garden', count: 4 }
			])
		])
	).toEqual({
		total: 16,
		tags: [
			{ tag: 'garden', count: 4 },
			{ tag: 'personal', count: 3 },
			{ tag: 'work', count: 3 },
			{ tag: null, count: 6 }
		]
	});
});

import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { userEvent } from 'vitest/browser';
import { render } from 'vitest-browser-svelte';
import { inventedMails, mailCounts, mailSenders, tags as defaultTags } from '../../../e2e/mails';
import type { components } from '../../lib/api/schema';
import type { TokenStore } from '../../lib/auth/token-store';
import { locale } from '../../lib/i18n/locale.svelte';
import { GROUP_MS } from '../../lib/status/grouped';
import { messages } from '../../lib/ui';
import '../../lib/ui/tokens.css';
import '../../lib/ui/base.css';
import Page from './+page.svelte';

type Schemas = components['schemas'];
type Query = Record<string, string | number | boolean | string[]>;

const mocks = vi.hoisted(() => ({
	get: vi.fn(),
	post: vi.fn(),
	stream: {} as { onEvent(event: unknown): void; onState(state: string): void }
}));
vi.mock('../../lib/api/app', () => ({ api: { GET: mocks.get, POST: mocks.post } }));
vi.mock('../../lib/auth/session.svelte', () => ({ session: { signedIn: true } }));
vi.mock('../../lib/nav/unread.svelte', () => ({ unread: { count: null } }));
// The real hub, on a stream the test drives.
vi.mock('../../lib/events/hub.svelte', async (original) => {
	const { createEventHub } = await original<typeof import('../../lib/events/hub.svelte')>();
	const events = createEventHub((options) => {
		Object.assign(mocks.stream, options);
		return new Promise(() => {});
	});
	events.start({ tokens: {} as TokenStore, onUnauthorized: () => {} });
	return { events };
});

/** Where the choice of the switch is kept. */
const KEPT = 'unified-mailbox.statistics-left-out';
const NOW = new Date(2026, 11, 29, 12, 0);
const at = (day: number, hour = 9) => new Date(2026, 11, day, hour).toISOString();

const api: Schemas['ClassifierStatusDto'] = {
	engine: 'api',
	model: 'claude-haiku-5-5',
	month: '2026-12',
	spent_nanodollars: 1_240_000_000,
	budget_nanodollars: null,
	warned: false,
	reached: false,
	paused_until: null,
	usage: null
};
const window = (window: Schemas['UsageWindowKindDto'], utilization: number, resets_at: string) => ({
	window,
	utilization,
	resets_at
});

let mails: Schemas['MailDto'][];
let accounts: unknown[];
let tags: Schemas['TagDto'][];
let claude: Schemas['ClassifierStatusDto'];
let failing: string | null;
/** What "archive all" would take, and how its jobs end. */
let archivable: number;
let job: Record<string, unknown>;

const mail = (over: Partial<Schemas['MailDto']>) => ({ ...inventedMails(0)[1], ...over });

beforeEach(() => {
	vi.useFakeTimers({
		toFake: ['Date', 'setInterval', 'clearInterval', 'setTimeout', 'clearTimeout'],
		now: NOW
	});
	locale.set('en');
	// Two days with mails, a tag deleted since, a mail that was not sorted.
	mails = [
		mail({ received_at: at(29), tag: 'work', is_read: false }),
		mail({ received_at: at(29, 8), tag: 'gone-tag', is_read: true }),
		mail({ received_at: at(27), tag: 'work', account_id: 2, is_read: false }),
		mail({ received_at: at(27, 8), tag: null, is_read: true, sender: 'shop@example.org' }),
		mail({ received_at: at(26), tag: 'spam', location: 'junk' }),
		mail({ received_at: at(10), tag: 'personal', is_read: true })
	];
	accounts = [
		{ id: 1, email: 'ann@example.com' },
		{ id: 2, email: 'ann@example.org' },
		{ id: 3, email: 'ann@example.net' }
	];
	tags = defaultTags;
	claude = api;
	failing = null;
	archivable = 3;
	job = {};
	localStorage.removeItem(KEPT);
	while (messages.current) messages.hide();
	mocks.post.mockReset().mockImplementation((path: string) =>
		Promise.resolve({
			data: { job_id: path.endsWith('/undo') ? 21 : 20 },
			response: { status: 202 }
		})
	);
	mocks.stream.onState('connected');
	mocks.get.mockReset().mockImplementation((path: string, init?: { params: { query: Query } }) => {
		const query = new URLSearchParams(
			Object.entries(init?.params.query ?? {}).flatMap(([key, value]) =>
				[value].flat().map((one) => [key, String(one)])
			)
		);
		const answers: Record<string, () => unknown> = {
			'/api/v1/accounts': () => ({ accounts, connectable: [] }),
			'/api/v1/tags': () => tags,
			'/api/v1/classifier/status': () => claude,
			'/api/v1/mails/counts': () => mailCounts(mails, query),
			'/api/v1/mails/senders': () => mailSenders(mails, query),
			'/api/v1/mails/archive-sender': () => ({ count: archivable }),
			'/api/v1/jobs/{id}': () => ({ status: 'succeeded', failed: 0, counters: {}, ...job })
		};
		const data = path === failing ? undefined : answers[path]();
		return Promise.resolve({ data, response: { status: data ? 200 : 500 } });
	});
});
afterEach(() => vi.useRealTimers());

type Screen = Awaited<ReturnType<typeof render>>;
/** The rows of a section: what they say, and what they open. */
const rows = (screen: Screen, title: string) =>
	screen
		.getByRole('region', { name: title })
		.getByRole('listitem')
		.elements()
		.map((row) => [
			row.textContent.replace(/\s+/g, ' ').trim(),
			row.querySelector('a')?.getAttribute('href') ?? null
		]);
const WEEK = 'Received, last 7 days';

describe('the seven days', () => {
	it('are columns, then a list that names each tag, the deleted one by its key', async () => {
		const screen = await render(Page);
		const day = screen.getByRole('button', { name: /mail/ });
		await expect.element(day.last()).toHaveAccessibleName('Today, Tuesday, December 29, 2 mails');
		expect(day.elements().map((one) => one.getAttribute('aria-label'))).toEqual([
			'Wednesday, December 23, 0 mails',
			'Thursday, December 24, 0 mails',
			'Friday, December 25, 0 mails',
			'Saturday, December 26, 0 mails',
			'Sunday, December 27, 2 mails',
			'Monday, December 28, 0 mails',
			'Today, Tuesday, December 29, 2 mails'
		]);
		const labels = [...document.querySelectorAll('button .day')].map((one) => one.textContent);
		expect(labels).toEqual(['Wed', 'Thu', 'Fri', 'Sat', 'Sun', 'Mon', 'Today']);
		expect(rows(screen, WEEK)).toEqual([
			['Work 50% 2', '/inbox?in=everywhere&tag=work&date=7d'],
			['gone-tag 25% 1', '/inbox?in=everywhere&tag=gone-tag&date=7d'],
			['Not sorted 25% 1', '/inbox?in=everywhere&untagged=1&date=7d']
		]);
		await expect
			.element(screen.getByRole('link', { name: '4 mails' }))
			.toHaveAttribute('href', '/inbox?in=everywhere&date=7d');
	});

	it('narrow the list to the day chosen, until it is chosen again', async () => {
		const screen = await render(Page);
		const sunday = screen.getByRole('button', { name: /Sunday/ });
		await sunday.click();
		await expect.element(sunday).toHaveAttribute('aria-pressed', 'true');
		const only = 'from=2026-12-27&to=2026-12-27';
		expect(rows(screen, WEEK)).toEqual([
			['Work 50% 1', `/inbox?in=everywhere&tag=work&${only}`],
			['Not sorted 50% 1', `/inbox?in=everywhere&untagged=1&${only}`]
		]);
		await expect
			.element(screen.getByRole('link', { name: '2 mails' }))
			.toHaveAttribute('href', `/inbox?in=everywhere&${only}`);
		await sunday.click();
		await expect.element(sunday).toHaveAttribute('aria-pressed', 'false');
		expect(rows(screen, WEEK)).toHaveLength(3);
	});

	it('say that a day is empty, without a link', async () => {
		const screen = await render(Page);
		await screen.getByRole('button', { name: /Monday/ }).click();
		await expect
			.element(screen.getByRole('status'))
			.toMatchTextContent(/^Monday, December 28 0 mails$/);
		expect(screen.getByRole('status').getByRole('link').elements()).toHaveLength(0);
		expect(rows(screen, WEEK)).toEqual([]);
	});

	it('forget the day chosen once it leaves the chart, at midnight', async () => {
		vi.setSystemTime(new Date(2026, 11, 29, 23, 58));
		const screen = await render(Page);
		await screen.getByRole('button', { name: /December 23/ }).click();
		await expect.element(screen.getByRole('status')).toMatchTextContent(/December 23/);
		await vi.advanceTimersByTimeAsync(3 * 60_000);
		await expect.element(screen.getByRole('status')).toMatchTextContent(/^The 7 days/);
		await expect
			.element(screen.getByRole('group').getByRole('button').last())
			.toHaveAccessibleName('Today, Wednesday, December 30, 0 mails');
	});

	it('draw each column to scale, all in one colour', async () => {
		mails = [
			mail({ received_at: at(29), tag: null }),
			mail({ received_at: at(29), tag: 'important' }),
			mail({ received_at: at(29), tag: 'newsletter' }),
			mail({ received_at: at(29), tag: 'work' }),
			mail({ received_at: at(28), tag: 'work' }),
			mail({ received_at: at(28), tag: 'work' })
		];
		const screen = await render(Page);
		await expect.element(screen.getByRole('button', { name: /Tuesday/ })).toBeInTheDocument();
		const column = (name: RegExp) =>
			screen.getByRole('button', { name }).element().querySelector<HTMLElement>('.column')!;
		const both = [column(/Tuesday/), column(/Monday/)];
		const [high, half] = both.map((one) => one.getBoundingClientRect().height);
		expect(half / high).toBeCloseTo(0.5, 1);
		for (const one of both) {
			expect(one.children).toHaveLength(0);
			expect(getComputedStyle(one).backgroundColor).toBe('rgb(98, 98, 107)');
		}
	});

	it('draw a bar for each tag, in its colour, to the scale of the longest', async () => {
		mails = [
			...[29, 29, 28, 27].map((day) => mail({ received_at: at(day), tag: 'work' })),
			mail({ received_at: at(29), tag: 'gone-tag' }),
			mail({ received_at: at(29), tag: 'newsletter' }),
			mail({ received_at: at(28), tag: 'newsletter' }),
			mail({ received_at: at(28), tag: null })
		];
		const screen = await render(Page);
		await expect.element(screen.getByRole('link', { name: '8 mails' })).toBeVisible();
		const bars = () =>
			screen
				.getByRole('region', { name: WEEK })
				.getByRole('listitem')
				.elements()
				.map((row) => {
					const bar = row.querySelector<HTMLElement>('.bar')!;
					const full = row.querySelector('.row')!.getBoundingClientRect().width;
					const part = Math.round((bar.getBoundingClientRect().width / full) * 100);
					return [part, bar.style.getPropertyValue('--tag')];
				});
		const color = (key: string) => defaultTags.find((tag) => tag.key === key)!.color;
		expect(bars()).toEqual([
			[100, color('work')],
			[50, color('newsletter')],
			[25, 'var(--mute)'],
			[25, 'var(--mute)']
		]);
		const painted = [...document.querySelectorAll('.bar')].map(
			(bar) => getComputedStyle(bar).backgroundColor
		);
		expect(new Set(painted).size).toBe(3);
		expect(painted.slice(2)).toEqual(['rgb(98, 98, 107)', 'rgb(98, 98, 107)']);
		// The scale is that of the day chosen.
		await screen.getByRole('button', { name: /Monday/ }).click();
		await expect.element(screen.getByRole('status')).toMatchTextContent(/^Monday/);
		expect(bars()).toEqual([
			[100, color('newsletter')],
			[100, color('work')],
			[100, 'var(--mute)']
		]);
	});

	it('show a bar for a tag with one mail among very many', async () => {
		mails = [
			...Array.from({ length: 2000 }, () => mail({ received_at: at(29), tag: 'work' })),
			mail({ received_at: at(29), tag: 'newsletter' })
		];
		const screen = await render(Page);
		await expect.element(screen.getByRole('link', { name: '2,001 mails' })).toBeVisible();
		const bars = [...document.querySelectorAll('.bar')];
		expect(bars.map((bar) => bar.getBoundingClientRect().width)[1]).toBe(2);
	});

	it('say it when no mail came', async () => {
		mails = [];
		const screen = await render(Page);
		await expect.element(screen.getByText('No mail received in the last 7 days.')).toBeVisible();
		await expect.element(screen.getByText('No mail received in the last 30 days.')).toBeVisible();
		expect(screen.getByRole('button').elements()).toHaveLength(0);
	});
});

it('gives the other numbers with their links, and none to a zero', async () => {
	const screen = await render(Page);
	await expect.element(screen.getByText('ann@example.net')).toBeVisible();
	expect(rows(screen, 'Unread in the inbox')).toEqual([
		['ann@example.com 1', '/inbox?is=unread&account=1'],
		['ann@example.org 1', '/inbox?is=unread&account=2'],
		['ann@example.net 0', null]
	]);
	expect(rows(screen, 'Set aside, last 7 days')).toEqual([
		['Spam 1', '/inbox?in=inbox&in=junk&tag=spam&date=7d'],
		['Look like phishing 0', null]
	]);
	expect(rows(screen, 'Sorted without you, last 30 days')).toEqual([
		['Mails with a tag 4', '/inbox?in=everywhere&is=tagged&date=30d']
	]);
});

it('names the senders, their address always there, and asks for ten', async () => {
	mails = [
		mail({ received_at: at(29), sender: 'a@example.com', sender_name: 'Bank\u202e' }),
		mail({ received_at: at(28), sender: 'a@example.com', sender_name: 'Old name' }),
		mail({ received_at: at(28), sender: 'b\u202e@example.com', sender_name: null })
	];
	const screen = await render(Page);
	await expect.element(screen.getByText('Bank')).toBeVisible();
	expect(rows(screen, 'Top senders, last 30 days')).toEqual([
		['Bank a@example.com 2 Archive all', '/inbox?in=everywhere&sender=a%40example.com&date=30d'],
		['b@example.com 1 Archive all', '/inbox?in=everywhere&sender=b%E2%80%AE%40example.com&date=30d']
	]);
	await expect
		.element(screen.getByRole('button', { name: 'Archive all: b@example.com', exact: true }))
		.toBeVisible();
	expect(mocks.get).toHaveBeenCalledWith('/api/v1/mails/senders', {
		// eslint-disable-next-line @typescript-eslint/no-unsafe-assignment -- the matcher is untyped
		params: { query: expect.objectContaining({ limit: 10, hide_spam: true }) }
	});
});

describe('the mails left out', () => {
	const SENDERS = 'Top senders, last 30 days';
	const include = (screen: Screen) => screen.getByRole('checkbox', { name: /^Include the/ });
	/** One of each: today at work, this month, a spam, and one too old. */
	const leaveOut = () => {
		for (const one of mails) one.sender_name = null;
		mails[0].left_out = true;
		mails[5].left_out = true;
		mails[4].left_out = true;
		mails.push(mail({ received_at: new Date(2026, 9, 1).toISOString(), left_out: true }));
	};

	it('are counted only once included, each link as its number', async () => {
		leaveOut();
		const screen = await render(Page);
		await expect.element(include(screen)).toHaveAccessibleName('Include the 2 mails left out');
		await expect.element(include(screen)).not.toBeChecked();
		const total = (count: number) => screen.getByRole('link', { name: `${count} mails` });
		const today = screen.getByRole('button', { name: /^Today/ });
		await expect
			.element(total(3))
			.toHaveAttribute('href', '/inbox?in=everywhere&statistics=counted&date=7d');
		await expect.element(today).toHaveAccessibleName(/1 mail$/);
		expect(rows(screen, WEEK)).toContainEqual([
			'Work 33% 1',
			'/inbox?in=everywhere&tag=work&statistics=counted&date=7d'
		]);
		expect(rows(screen, SENDERS)).toContainEqual([
			'sender@example.com 2 Archive all',
			'/inbox?in=everywhere&sender=sender%40example.com&statistics=counted&date=30d'
		]);
		const others = [
			'Unread in the inbox',
			'Set aside, last 7 days',
			'Sorted without you, last 30 days'
		];
		const before = others.map((title) => rows(screen, title));
		expect(
			before
				.flat()
				.map(([, href]) => href)
				.join()
		).not.toContain('statistics=');

		await include(screen).click();
		await expect.element(total(4)).toHaveAttribute('href', '/inbox?in=everywhere&date=7d');
		await expect.element(today).toHaveAccessibleName(/2 mails$/);
		expect(rows(screen, WEEK)).toContainEqual([
			'Work 50% 2',
			'/inbox?in=everywhere&tag=work&date=7d'
		]);
		expect(rows(screen, SENDERS)).toContainEqual([
			'sender@example.com 4 Archive all',
			'/inbox?in=everywhere&sender=sender%40example.com&date=30d'
		]);
		expect(others.map((title) => rows(screen, title))).toEqual(before);
		await expect.element(include(screen)).toHaveAccessibleName('Include the 2 mails left out');

		await include(screen).click();
		await expect.element(total(3)).toBeVisible();
	});

	it('do not say that nothing came when all of it was left out', async () => {
		mails = [mail({ received_at: at(29), left_out: true })];
		const screen = await render(Page);
		await expect.element(screen.getByText('No mail counted in the last 7 days.')).toBeVisible();
		await expect.element(screen.getByText('No mail counted in the last 30 days.')).toBeVisible();
		await include(screen).click();
		await expect.element(screen.getByRole('link', { name: '1 mail' })).toBeVisible();
	});

	it('that cannot be counted show no number, rather than no switch', async () => {
		const read = mocks.get.getMockImplementation()!;
		mocks.get.mockImplementation((path: string, init?: { params: { query: Query } }) =>
			init?.params.query.left_out === true ? Promise.resolve({}) : (read(path, init) as unknown)
		);
		const screen = await render(Page);
		await expect.element(screen.getByText('The statistics could not be loaded.')).toBeVisible();
		expect(screen.getByRole('region').elements()).toHaveLength(0);
	});

	it('have no switch when there are none', async () => {
		const screen = await render(Page);
		await expect.element(screen.getByRole('region', { name: WEEK })).toBeVisible();
		expect(include(screen).elements()).toHaveLength(0);
	});

	it('are included on the next visit too', async () => {
		leaveOut();
		mails[5].left_out = false;
		const screen = await render(Page);
		await expect.element(include(screen)).toHaveAccessibleName('Include the mail left out');
		await include(screen).click();
		await expect.element(screen.getByRole('link', { name: '4 mails' })).toBeVisible();
		await screen.unmount();
		const again = await render(Page);
		await expect.element(include(again)).toBeChecked();
		await expect.element(again.getByRole('link', { name: '4 mails' })).toBeVisible();
	});

	it('stay included without storage, as long as the page', async () => {
		leaveOut();
		const refuse = vi.spyOn(Storage.prototype, 'setItem').mockImplementation(() => {
			throw new DOMException('refused');
		});
		try {
			const screen = await render(Page);
			await include(screen).click();
			await expect.element(screen.getByRole('link', { name: '4 mails' })).toBeVisible();
			mails.push(mail({ received_at: at(28) }));
			mocks.stream.onEvent({ type: 'mails_changed' });
			await vi.advanceTimersByTimeAsync(GROUP_MS);
			await expect.element(screen.getByRole('link', { name: '5 mails' })).toBeVisible();
			await expect.element(include(screen)).toBeChecked();
		} finally {
			refuse.mockRestore();
		}
	});

	it('leave the numbers on screen until the new ones are there', async () => {
		leaveOut();
		const screen = await render(Page);
		await expect.element(screen.getByRole('link', { name: '3 mails' })).toBeVisible();
		const read = mocks.get.getMockImplementation()!;
		let go = (): void => {};
		const wait = new Promise<void>((done) => (go = done));
		mocks.get.mockImplementation(async (path: string, init?: { params: { query: Query } }) => {
			await wait;
			return read(path, init) as unknown;
		});
		await include(screen).click();
		await expect.element(include(screen)).toBeChecked();
		await expect
			.element(screen.getByRole('link', { name: '3 mails' }))
			.toHaveAttribute('href', '/inbox?in=everywhere&statistics=counted&date=7d');
		go();
		await expect.element(screen.getByRole('link', { name: '4 mails' })).toBeVisible();
	});
});

describe('Claude', () => {
	const section = (screen: Screen) => screen.getByRole('region', { name: 'Claude' });

	it('through the API is what the month cost', async () => {
		const screen = await render(Page);
		await expect
			.element(section(screen))
			.toMatchTextContent(
				/Claude Haiku 5\.5, through the API Spent in December 2026 \(UTC\) \$1\.24 No budget set/
			);
	});

	it('has a budget, and says nothing of a pause that ended', async () => {
		claude = { ...api, budget_nanodollars: 4_960_000_000, paused_until: at(29, 11) };
		const screen = await render(Page);
		await expect.element(section(screen)).toMatchTextContent(/Of a budget of \$4\.96$/);
		expect(section(screen).element().textContent).not.toContain('Paused');
		const used = section(screen).element().querySelector('.used')!;
		const share = used.getBoundingClientRect().width / used.parentElement!.clientWidth;
		expect(share).toBeCloseTo(0.25, 1);
	});

	it('has a budget, that may be spent, and a pause', async () => {
		claude = {
			...api,
			spent_nanodollars: 5_000_000_000,
			budget_nanodollars: 5_000_000_000,
			reached: true,
			paused_until: at(29, 14)
		};
		const screen = await render(Page);
		await expect.element(section(screen)).toMatchTextContent(/Of a budget of \$5\.00/);
		await expect.element(section(screen)).toMatchTextContent(/Paused until 02:00 PM\./);
		await expect.element(section(screen)).toMatchTextContent(/The budget is spent/);
	});

	it('with a subscription is the use of its limits, without a cost', async () => {
		claude = {
			...api,
			engine: 'claude_code',
			spent_nanodollars: 0,
			usage: {
				observed_at: at(29, 11),
				windows: [window('five_hour', 0.13, at(29, 14)), window('seven_day', 1.02, at(31))]
			}
		};
		const screen = await render(Page);
		await expect
			.element(section(screen))
			.toMatchTextContent(
				/with a Claude subscription 5-hour limit 13% Starts again: 02:00 PM\s*Weekly limit 102% Starts again: Thursday, December 31.* As told with the last mail sorted: 11:00 AM\.$/
			);
		// Past the limit, the bar is full.
		const used = [...section(screen).element().querySelectorAll('.used')];
		const track = used[1].parentElement!.clientWidth;
		expect(used[0].getBoundingClientRect().width / track).toBeCloseTo(0.13, 1);
		expect(used[1].getBoundingClientRect().width).toBeCloseTo(track, 0);

		// The period of five hours ends while the page is open.
		vi.setSystemTime(at(29, 15));
		await vi.advanceTimersByTimeAsync(60_000);
		await expect.element(section(screen)).not.toMatchTextContent(/5-hour limit/);
		await expect.element(section(screen)).toMatchTextContent(/Weekly limit/);
		// Then the week: nothing is known any more, not even when it was told.
		vi.setSystemTime(at(31, 10));
		await vi.advanceTimersByTimeAsync(60_000);
		await expect
			.element(section(screen))
			.toMatchTextContent(/subscription is known after the next sorted mail\.$/);
	});

	it('with a subscription may be unknown, and still shows what the API cost', async () => {
		claude = { ...api, engine: 'claude_code' };
		const screen = await render(Page);
		await expect
			.element(section(screen))
			.toMatchTextContent(/known after the next sorted mail\..*Spent in December 2026.*\$1\.24/);
	});
});

describe('loading', () => {
	it.each([
		'/api/v1/accounts',
		'/api/v1/tags',
		'/api/v1/classifier/status',
		'/api/v1/mails/counts',
		'/api/v1/mails/senders'
	])('without %s shows no number, then all of them', async (path) => {
		failing = path;
		const screen = await render(Page);
		await expect.element(screen.getByText('The statistics could not be loaded.')).toBeVisible();
		expect(screen.getByRole('region').elements()).toHaveLength(0);
		failing = null;
		await screen.getByRole('button', { name: 'Try again' }).click();
		await expect.element(screen.getByRole('region', { name: WEEK })).toBeVisible();
		expect(screen.getByText('The statistics could not be loaded.').elements()).toHaveLength(0);
	});

	it('says that it loads, without a 0', async () => {
		mocks.get.mockImplementation(() => new Promise(() => {}));
		const screen = await render(Page);
		await expect.element(screen.getByRole('status')).toHaveTextContent('Loading…');
		expect(screen.getByRole('main').element().textContent).not.toContain('0');
	});

	// A day or an account left out would be shown as a 0.
	it.each([
		['a day', (query: Query) => 'until' in query],
		['an account', (query: Query) => 'account_id' in query]
	])('without the count of %s shows no number', async (_, lost) => {
		const answer = mocks.get.getMockImplementation()!;
		mocks.get.mockImplementation((path: string, init?: { params: { query: Query } }) =>
			init && lost(init.params.query) ? Promise.resolve({}) : (answer(path, init) as unknown)
		);
		const screen = await render(Page);
		await expect.element(screen.getByText('The statistics could not be loaded.')).toBeVisible();
		expect(screen.getByRole('region').elements()).toHaveLength(0);
	});

	// `mails_changed` is below. A pause of Claude stores no mail: only the sync tells it.
	it.each(['tags_changed', 'accounts_changed', 'sync_changed', 'classifier_budget'])(
		'follows %s',
		async (type) => {
			const screen = await render(Page);
			await expect.element(screen.getByRole('region', { name: 'Claude' })).toBeVisible();
			claude = { ...api, paused_until: at(29, 14) };
			mocks.stream.onEvent({ type });
			await vi.advanceTimersByTimeAsync(GROUP_MS);
			await expect.element(screen.getByText('Paused until 02:00 PM.')).toBeVisible();
		}
	);

	it('follows the mails, and keeps the numbers when it fails', async () => {
		const screen = await render(Page);
		await expect.element(screen.getByRole('link', { name: '4 mails' })).toBeVisible();
		mails = [...mails, mail({ received_at: at(29, 11), tag: 'work' })];
		mocks.stream.onEvent({ type: 'mails_changed' });
		await vi.advanceTimersByTimeAsync(GROUP_MS);
		await expect.element(screen.getByRole('link', { name: '5 mails' })).toBeVisible();
		failing = '/api/v1/tags';
		mocks.stream.onEvent({ type: 'tags_changed' });
		await vi.advanceTimersByTimeAsync(GROUP_MS);
		await expect.element(screen.getByText(/may be out of date/)).toBeVisible();
		await expect.element(screen.getByRole('link', { name: '5 mails' })).toBeVisible();
	});

	it('invites to connect an account when there is none', async () => {
		accounts = [];
		const screen = await render(Page);
		await expect
			.element(screen.getByRole('link', { name: 'Connect one in Settings' }))
			.toHaveAttribute('href', '/settings');
		expect(screen.getByRole('region').elements()).toHaveLength(0);
	});
});

describe('archive all', () => {
	async function ask() {
		mails = [mail({ received_at: at(29), sender: 'a@example.com', sender_name: 'Shop' })];
		const screen = await render(Page);
		// From the keyboard: a click gives no focus to a button in every browser.
		const button = screen.getByRole('button', { name: 'Archive all: a@example.com' });
		await expect.element(button).toBeVisible();
		(button.element() as HTMLElement).focus();
		await userEvent.keyboard('{Enter}');
		return screen;
	}
	const text = () => messages.current?.text;

	it('gives the number first, and nothing moves when cancelled', async () => {
		const screen = await ask();
		const dialog = screen.getByRole('dialog', {
			name: 'Archive all the mails from a@example.com?'
		});
		await expect
			.element(dialog)
			.toMatchTextContent(/3 mails in the inbox will be archived.*Locked mails stay/);
		expect(mocks.get).toHaveBeenCalledWith('/api/v1/mails/archive-sender', {
			params: { query: { sender: 'a@example.com' } }
		});
		await dialog.getByRole('button', { name: 'Cancel' }).click();
		await expect.element(dialog).not.toBeInTheDocument();
		await expect.element(screen.getByRole('button', { name: /^Archive all/ })).toHaveFocus();
		expect(mocks.post).not.toHaveBeenCalled();
	});

	it('archives, then undoes', async () => {
		const screen = await ask();
		await screen.getByRole('dialog').getByRole('button', { name: 'Archive all' }).click();
		expect(mocks.post).toHaveBeenCalledWith('/api/v1/mails/archive-sender', {
			body: { sender: 'a@example.com' }
		});
		await vi.waitFor(() => expect(text()).toBe('3 mails archived.'));
		messages.undo();
		await vi.waitFor(() => expect(text()).toBe('Action undone.'));
		expect(mocks.post).toHaveBeenLastCalledWith('/api/v1/mails/moves/{job_id}/undo', {
			params: { path: { job_id: 20 } }
		});
	});

	it.each([
		[{ failed: 1 }, '2 mails archived. 1 mail could not be moved.', true],
		[{ failed: 3 }, '3 mails could not be moved.', false],
		[{ status: 'failed' }, 'Some mails may not have been moved.', true]
	])('says how a job that ends with %o went', async (end, said, undo) => {
		job = end;
		const screen = await ask();
		await screen.getByRole('dialog').getByRole('button', { name: 'Archive all' }).click();
		await vi.waitFor(() => expect(text()).toBe(said));
		expect(messages.current?.undo !== undefined).toBe(undo);
	});

	it('says when an undo left mails where they are', async () => {
		const screen = await ask();
		await screen.getByRole('dialog').getByRole('button', { name: 'Archive all' }).click();
		await vi.waitFor(() => expect(text()).toBe('3 mails archived.'));
		job = { counters: { skipped: 2 } };
		messages.undo();
		await vi.waitFor(() => expect(text()).toBe('2 mails could not be put back.'));
	});

	it('asks nothing when there is nothing to archive', async () => {
		archivable = 0;
		await ask();
		await vi.waitFor(() => expect(text()).toMatch(/^No mail from this sender/));
	});

	it('says when it could not count, or not start', async () => {
		failing = '/api/v1/mails/archive-sender';
		const screen = await ask();
		await vi.waitFor(() => expect(text()).toMatch(/^The mails could not be archived/));
		failing = null;
		messages.hide();
		mocks.post.mockRejectedValue(new TypeError());
		await screen.getByRole('button', { name: 'Archive all: a@example.com' }).click();
		await screen.getByRole('dialog').getByRole('button', { name: 'Archive all' }).click();
		await vi.waitFor(() => expect(text()).toMatch(/^The mails could not be archived/));
	});

	const confirm = async (screen: Awaited<ReturnType<typeof ask>>) =>
		screen.getByRole('dialog').getByRole('button', { name: 'Archive all' }).click();
	const ends = (id: number, failed: number) =>
		mocks.stream.onEvent({ type: 'job', job: { id, status: 'succeeded', failed, counters: {} } });

	it('undoes before the end of the job, which then says nothing', async () => {
		job = { status: 'running' };
		const screen = await ask();
		await confirm(screen);
		await vi.waitFor(() => expect(text()).toBe('3 mails archived.'));
		messages.undo();
		await vi.waitFor(() => expect(mocks.post).toHaveBeenCalledTimes(2));
		await vi.advanceTimersByTimeAsync(0);
		ends(21, 0);
		await vi.waitFor(() => expect(text()).toBe('Action undone.'));
		ends(20, 1);
		await vi.advanceTimersByTimeAsync(10);
		expect(text()).toBe('Action undone.');
	});

	it('says when an undo did not start, or ended nobody knows how', async () => {
		const screen = await ask();
		await confirm(screen);
		await vi.waitFor(() => expect(text()).toBe('3 mails archived.'));
		mocks.post.mockRejectedValueOnce(new TypeError());
		messages.undo();
		await vi.waitFor(() => expect(text()).toBe('3 mails could not be put back.'));
		await screen.getByRole('button', { name: /^Archive all/ }).click();
		await confirm(screen);
		await vi.waitFor(() => expect(text()).toBe('3 mails archived.'));
		await vi.advanceTimersByTimeAsync(0);
		job = { status: 'failed' };
		messages.undo();
		await vi.waitFor(() => expect(text()).toBe('Some mails may not have been put back.'));
	});

	it('speaks of one mail', async () => {
		archivable = 1;
		const screen = await ask();
		await expect
			.element(screen.getByRole('dialog'))
			.toMatchTextContent(/1 mail in the inbox will be archived\./);
	});

	it('counts once for two presses, and says when it cannot', async () => {
		const get = mocks.get.getMockImplementation()!;
		let refuse!: () => void;
		const slow = new Promise((_, reject) => (refuse = () => reject(new TypeError())));
		mocks.get.mockImplementation((path: string, init: unknown) =>
			path === '/api/v1/mails/archive-sender' ? slow : (get(path, init) as unknown)
		);
		await ask();
		await userEvent.keyboard('{Enter}');
		refuse();
		await vi.waitFor(() => expect(text()).toMatch(/^The mails could not be archived/));
		const counts = mocks.get.mock.calls.filter(([path]) => String(path).endsWith('archive-sender'));
		expect(counts).toHaveLength(1);
	});
});

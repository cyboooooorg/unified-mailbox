import { tick } from 'svelte';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { page as browser, userEvent } from 'vitest/browser';
import { render } from 'vitest-browser-svelte';
import { tags } from '../../../e2e/mails';
import { locale } from '../i18n/locale.svelte';
import { messages } from '../ui';
import '../ui/tokens.css';
import '../ui/base.css';
import {
	createAttachments,
	type Attachment,
	type AttachmentList,
	type AttachmentsDeps
} from './attachments.svelte';
import { createConversation, type ConversationDeps } from './conversation.svelte';
import Reader from './Reader.svelte';
import { createReader, type Facts, type View } from './reader.svelte';

// Of the default palette, highlighter in light mode.
const DANGER = 'rgb(155, 28, 28)';
const INK = 'rgb(23, 23, 26)';

const facts = (over: Partial<Facts> = {}): Facts => ({
	id: 1,
	account_id: 1,
	received_at: '2026-01-05T09:00:00Z',
	sender: 'ann@example.com',
	sender_name: 'Ann Invented',
	recipients: ['bob@example.net', 'cleo@example.org'],
	subject: 'Invented subject',
	location: 'inbox',
	folder_path: null,
	sent: false,
	tag: 'work',
	sorted: true,
	is_phishing: false,
	is_read: true,
	locked: false,
	muted: false,
	gone: false,
	spam_confirmed: false,
	left_out: false,
	to_reply: false,
	waiting: false,
	gone_since: null,
	summary: 'An invented summary.',
	reason: 'An invented reason.',
	authenticated: true,
	text: 'First line\nhttps://example.org/a',
	text_truncated: false,
	formatted: true,
	corrected: null,
	...over
});

const view = (over: Partial<View> = {}): View => ({
	document: {
		url: `${DOCUMENT}#a`,
		url_with_images: `${DOCUMENT}#a&images=1`,
		expires_at: '2026-01-05T09:10:00Z'
	},
	load_images: false,
	remote_images: 12,
	shown_images: [],
	links: [
		{ text: 'Offers', url: 'https://example.org/offers' },
		{ text: '', url: 'https://xn--exmple-cua.test/a-very-long-path' }
	],
	truncated: false,
	...over
});

let answer: {
	facts: Facts | 'missing' | null;
	view: View | 'refused' | 'missing' | null;
};
const fetchList = vi.fn<AttachmentsDeps['fetchList']>();
const prepare = vi.fn<AttachmentsDeps['prepare']>();
const save = vi.fn<AttachmentsDeps['save']>();
const fetchConversation = vi.fn<ConversationDeps['fetch']>();
const onopen = vi.fn();
const onclose = vi.fn();
const onmark = vi.fn();
const onkey = vi.fn();
const ontag = vi.fn();
const onphishing = vi.fn();
const onconfirm = vi.fn();
const onleaveout = vi.fn();
const onsettle = vi.fn();
const ontrust = vi.fn();

/** A document with the head the server writes. */
const DOCUMENT = URL.createObjectURL(
	new Blob(
		[
			'<!doctype html><meta charset="utf-8"><style></style><p>Invented</p>' +
				'<a title="https://example.org/far">Far</a>'
		],
		{ type: 'text/html' }
	)
);

beforeEach(async () => {
	answer = { facts: facts(), view: view() };
	for (const one of [fetchList, prepare, save]) one.mockReset();
	fetchConversation.mockReset().mockResolvedValue({ mails: [], total: 1 });
	onopen.mockReset();
	fetchList.mockResolvedValue({ files: [], complete: true });
	prepare.mockResolvedValue({ url: '/invented' });
	onclose.mockReset();
	onmark.mockReset();
	for (const one of [ontag, onphishing, onconfirm, onleaveout, onsettle, ontrust]) one.mockReset();
	messages.hide();
	locale.set('en');
	await browser.viewport(1100, 800);
});
afterEach(() => vi.useRealTimers());

const never = new Promise<never>(() => {});

/** The reader on a mail; `pending` leaves one of the two requests without an answer. */
async function read(pending?: 'facts' | 'view', known: typeof tags = []) {
	const reader = createReader({
		fetchFacts: (id) =>
			pending === 'facts'
				? never
				: Promise.resolve(
						typeof answer.facts === 'object' && answer.facts
							? { ...answer.facts, id }
							: answer.facts
					),
		openView: () => (pending === 'view' ? never : Promise.resolve(answer.view)),
		now: () => Date.now()
	});
	const screen = await render(Reader, {
		reader,
		attachments: createAttachments({ fetchList, prepare, save }),
		conversation: createConversation({ fetch: fetchConversation }),
		onopen,
		focus: false,
		onfocused: () => {},
		account: 'me@example.com',
		tags: known,
		tagOpen: false,
		ontag,
		onphishing,
		onconfirm,
		onleaveout,
		onsettle,
		onhistory: vi.fn(),
		onclose,
		onmark,
		onlock: vi.fn(),
		onmute: vi.fn(),
		onmove: () => {},
		ontrust,
		onkey
	});
	reader.open(1);
	return { screen, reader };
}

const heading = () => browser.getByRole('heading', { level: 1 });
const text = (what: string | RegExp) => browser.getByText(what);
const button = (name: string) => browser.getByRole('button', { name });
const frame = () => document.querySelector('iframe');
/** The value beside a label of the table. */
const fact = (label: string) =>
	[...document.querySelectorAll('dt')]
		.find((one) => one.textContent === label)
		?.nextElementSibling?.textContent?.trim();
const labels = () => [...document.querySelectorAll('dt')].map((one) => one.textContent);

describe('the states', () => {
	it('announces that the facts, then the mail, are loading', async () => {
		await read('facts');
		await expect.element(heading()).toHaveTextContent('Loading the mail…');
		await expect.element(browser.getByRole('status')).toHaveTextContent('Loading the mail…');
		expect(labels()).toEqual([]);
	});

	it('shows the facts and no text while the document is on its way', async () => {
		await read('view');
		await expect.element(heading()).toHaveTextContent('Invented subject');
		expect(labels()).toContain('From');
		await expect.element(browser.getByRole('status')).toHaveTextContent('Loading the mail…');
		await expect.element(text(/First line/)).not.toBeInTheDocument();
		expect(frame()).toBeNull();
	});

	it('shows the document in a sandboxed frame, at its address only', async () => {
		await read();
		await expect.poll(frame).not.toBeNull();
		expect(frame()!.getAttribute('sandbox')).toBe('allow-same-origin');
		expect(frame()!.getAttribute('src')).toBe(`${DOCUMENT}#a`);
		expect(frame()!.hasAttribute('srcdoc')).toBe(false);
		expect(frame()!.title).toBe('Content of the mail');
	});

	it('shows the text with a message and a way to try again, then the document', async () => {
		answer.view = null;
		await read();
		await expect.element(text('The formatted mail could not be loaded.')).toBeVisible();
		await expect.element(text(/First line/)).toBeVisible();
		answer.view = view();
		await button('Try again').click();
		await expect.poll(frame).not.toBeNull();
	});

	it('shows the text of a mail without HTML, its lines and addresses as they are', async () => {
		answer.view = view({ document: null, links: [] });
		await read();
		const body = text(/First line/);
		await expect.element(body).toBeVisible();
		expect(getComputedStyle(body.element()).whiteSpace).toBe('pre-wrap');
		expect(body.element().textContent).toBe('First line\nhttps://example.org/a');
		expect(body.element().querySelector('a')).toBeNull();
		await expect.element(button('Plain text')).not.toBeInTheDocument();
		await expect.element(button('Try again')).not.toBeInTheDocument();
	});

	it('says why a mail only shows as text, and lists no link', async () => {
		answer.facts = facts({ formatted: false });
		await read();
		await expect.element(text('This mail is only shown as text, for your safety.')).toBeVisible();
		await expect.element(text(/First line/)).toBeVisible();
		await expect.element(button('Try again')).not.toBeInTheDocument();
	});

	it('notes since when a mail is missing, with its text and without another try', async () => {
		answer.facts = facts({ gone: true, gone_since: '2026-01-07T09:00:00Z' });
		await read();
		await expect.element(text('Missing from the mailbox since Jan 7, 2026.')).toBeVisible();
		await expect.element(text(/First line/)).toBeVisible();
		await expect.element(button('Try again')).not.toBeInTheDocument();
		await expect.element(button('Mark as unread')).toBeDisabled();
	});

	it('notes a mail the mailbox no longer has, before the index knows', async () => {
		answer.view = 'missing';
		await read();
		await expect.element(text('Missing from the mailbox.')).toBeVisible();
		await expect.element(button('Try again')).not.toBeInTheDocument();
	});

	it('says that a mail has no text', async () => {
		answer = { facts: facts({ text: null }), view: view({ document: null, links: [] }) };
		await read();
		await expect.element(text('This mail has no text.')).toBeVisible();
	});

	// At 700 px, the way back alone makes the bar.
	for (const width of [1100, 700]) {
		it(`keep the title at the same height in ${width} px`, async () => {
			await browser.viewport(width, 800);
			/** From the top of the reader to the title. */
			const height = async (title: string) => {
				await expect.element(heading()).toHaveTextContent(title);
				const top = heading().element().getBoundingClientRect().top;
				return top - document.querySelector('section')!.getBoundingClientRect().top;
			};
			const { screen } = await read('facts');
			const loading = await height('Loading the mail…');
			await screen.unmount();
			answer.facts = 'missing';
			const { screen: missing } = await read();
			const gone = await height('This mail no longer exists');
			await missing.unmount();
			answer.facts = null;
			const { screen: broken } = await read();
			const failed = await height('Mail not loaded');
			await broken.unmount();
			answer.facts = facts({ subject: 'An invented subject' });
			await read();
			await expect.element(button('Archive')).toBeVisible();
			const ready = await height('An invented subject');
			expect([loading, gone, failed]).toEqual([ready, ready, ready]);
		});
	}

	it('says that a mail no longer exists, with the way back', async () => {
		answer.facts = 'missing';
		await read();
		await expect.element(heading()).toHaveTextContent('This mail no longer exists');
		await button('Back to the list').click();
		expect(onclose).toHaveBeenCalledTimes(1);
	});

	it('says that the facts are out of reach, and tries again', async () => {
		answer.facts = null;
		await read();
		await expect
			.element(browser.getByRole('alert'))
			.toHaveTextContent('This mail could not be loaded.');
		answer.facts = facts();
		await button('Try again').click();
		await expect.element(heading()).toHaveTextContent('Invented subject');
	});

	it('says when a mail or its text was cut', async () => {
		answer = { facts: facts({ text_truncated: true }), view: view({ truncated: true }) };
		await read();
		await expect.element(text('This mail was too long, and was cut.')).toBeVisible();
		await button('Plain text').click();
		await expect.element(text('This mail was too long, and was cut.')).toBeVisible();
	});
});

describe('the facts', () => {
	async function shown(over: Partial<Facts>) {
		answer = { facts: facts(over), view: view({ document: null }) };
		await read();
		await expect.element(browser.getByRole('term').first()).toBeVisible();
	}

	it('are always in the same order', async () => {
		await shown({ locked: true, muted: true, left_out: true });
		expect(labels()).toEqual([
			'From',
			'Received',
			'Filed under',
			'Why',
			'Summary',
			'Lock',
			'Conversation',
			'Statistics'
		]);
		// Muted, and alone in its conversation.
		expect(fact('Conversation')).not.toContain('See the');
		expect(fact('Statistics')).toBe('Left out of the statistics.');
		expect(fact('From')).toContain('Ann Invented');
		expect(fact('From')).toContain('ann@example.com');
		expect(fact('From')).toContain('Verified sender');
		expect(fact('Received')).toMatch(/Jan 5, 2026.*me@example\.com/);
		expect(fact('Filed under')).toBe('Work');
		expect(fact('Why')).toBe('An invented reason.');
		expect(fact('Summary')).toBe('An invented summary.');
		expect(fact('Lock')).toBe('No automatic action moves this mail.');
		expect(fact('Conversation')).toBe(
			'Muted: its next mails go straight to the archive, without Claude.'
		);
		await expect.element(button('Work')).not.toBeInTheDocument();
	});

	it('leave out a reason or a summary the classifier did not give', async () => {
		await shown({ reason: null, summary: null, tag: null, authenticated: false });
		expect(labels()).toEqual(['From', 'Received', 'Filed under']);
		expect(fact('Filed under')).toBe('No tag');
		expect(fact('From')).toContain('Sender not verified');
	});

	it('say that a mail is not sorted yet, without why nor summary', async () => {
		await shown({ sorted: false, tag: null });
		expect(labels()).toEqual(['From', 'Received', 'Filed under']);
		expect(fact('Filed under')).toBe('Not sorted');
	});

	it('say who a sent mail went to, and nothing about sorting', async () => {
		await shown({ sent: true, sorted: false, tag: null, reason: null, summary: null });
		expect(labels()).toEqual(['To', 'Received']);
		expect(fact('To')).toBe('bob@example.net, cleo@example.org');
	});

	it('say that a sent mail has no visible recipient', async () => {
		await shown({ sent: true, recipients: [] });
		expect(fact('To')).toBe('(no visible recipient)');
	});

	it.each([
		['a name', { sender_name: null }, 'ann@example.com'],
		['an address', { sender: null }, 'Ann Invented (no address)'],
		['both', { sender: null, sender_name: null }, '(unknown sender)']
	])('show a sender without %s', async (_, over, expected) => {
		await shown(over);
		expect(document.querySelector('.who')!.textContent).toBe(expected);
	});

	it('warn above the facts about phishing, with an icon and text', async () => {
		await shown({ is_phishing: true, formatted: false, tag: 'spam' });
		const warning = browser.getByRole('note').first();
		await expect.element(warning).toMatchTextContent(/This mail looks like phishing\./);
		expect(warning.element().querySelector('svg')).not.toBeNull();
		expect(
			warning.element().compareDocumentPosition(document.querySelector('dl')!) &
				Node.DOCUMENT_POSITION_FOLLOWING
		).toBeTruthy();
	});

	it('show the phishing warning in the danger colour, its text in the main one', async () => {
		await shown({ is_phishing: true, formatted: false, tag: 'spam' });
		const warning = browser.getByRole('note').first();
		await expect.element(warning).toHaveStyle({ borderTopColor: DANGER });
		const colors = ['svg', 'p', 'strong'].map(
			(part) => getComputedStyle(warning.element().querySelector(part)!).color
		);
		expect(colors).toEqual([DANGER, INK, INK]);
	});

	it('keep the danger colour out of the note on a missing mail', async () => {
		await shown({ is_phishing: true, formatted: false, tag: 'spam', gone: true });
		const note = browser.getByRole('note').nth(1);
		await expect.element(note).toMatchTextContent(/Missing from the mailbox/);
		// Of the default palette, --mute.
		expect(getComputedStyle(note.element().querySelector('svg')!).color).toBe('rgb(98, 98, 107)');
	});

	it('name a mail without a subject', async () => {
		await shown({ subject: '' });
		await expect.element(heading()).toHaveTextContent('(no subject)');
	});

	it.each([360, 1100])('hold a subject of 300 characters at %d px', async (width) => {
		await browser.viewport(width, 800);
		await shown({ subject: 'a'.repeat(300), sender: `${'b'.repeat(200)}@example.com` });
		expect(document.documentElement.scrollWidth).toBe(document.documentElement.clientWidth);
		const size = getComputedStyle(heading().element()).fontSize;
		expect(size).toBe(width < 600 ? '26px' : '30px');
		const [label, value] = [...document.querySelector('dl > div')!.children].map((one) =>
			one.getBoundingClientRect()
		);
		// Under 600 px each label is above its value.
		if (width < 600) expect(value.top).toBeGreaterThanOrEqual(label.bottom);
		else expect(value.left).toBeGreaterThanOrEqual(label.right);
	});
});

describe('above the mail', () => {
	it('on a phone, its small buttons do not take the presses of each other', async () => {
		await browser.viewport(320, 700);
		// Longer than English: they take two lines.
		locale.set('fr');
		await read();
		await expect.poll(() => document.querySelectorAll('.tools button').length).toBe(3);
		const boxes = [...document.querySelectorAll('.tools button')].map((one) =>
			one.getBoundingClientRect()
		);
		expect(boxes.map(({ height }) => height)).toEqual([32, 32, 32]);
		const lines = [...new Set(boxes.map(({ top }) => top))];
		expect(lines).toHaveLength(2);
		// 44 px each, without an overlap.
		expect(lines[1] - lines[0]).toBeGreaterThanOrEqual(44);
	});

	it('loads the images on demand, and says when it cannot', async () => {
		await read();
		await expect.element(button('Load images (12)')).toBeVisible();
		const first = answer.view;
		answer.view = null;
		await button('Load images (12)').click();
		await expect.poll(() => messages.current?.text).toBe('The images could not be loaded.');
		answer.view = first;
		await button('Load images (12)').click();
		await expect.element(button('Load images (12)')).not.toBeInTheDocument();
		expect(frame()!.getAttribute('src')).toBe(`${DOCUMENT}#a&images=1`);
	});

	it('switches to plain text and back', async () => {
		await read();
		await button('Plain text').click();
		await expect.element(text(/First line/)).toBeVisible();
		expect(frame()).toBeNull();
		await expect.element(button('Load images (12)')).not.toBeInTheDocument();
		await button('Formatted').click();
		await expect.poll(frame).not.toBeNull();
	});

	it('lists the links with their whole address, to copy and never to follow', async () => {
		const writeText = vi.spyOn(navigator.clipboard, 'writeText').mockResolvedValue();
		await read();
		await button('Links (2)').click();
		const panel = browser.getByRole('dialog');
		await expect.element(panel).toMatchTextContent(/Offers.*https:\/\/example\.org\/offers/s);
		await expect.element(panel).toMatchTextContent(/\(no text\).*xn--exmple-cua/s);
		expect(panel.element().querySelector('a')).toBeNull();
		await panel.getByRole('button', { name: 'Copy https://example.org/offers' }).click();
		expect(writeText).toHaveBeenCalledExactlyOnceWith('https://example.org/offers');
		await expect.poll(() => messages.current?.text).toBe('Address copied.');
		writeText.mockRejectedValue(new Error('refused'));
		vi.spyOn(document, 'execCommand').mockReturnValue(false);
		await panel.getByRole('button', { name: 'Copy https://example.org/offers' }).click();
		await expect.poll(() => messages.current?.text).toMatch(/could not be copied/);
		vi.restoreAllMocks();
	});
});

describe('read or unread', () => {
	it.each([
		[true, 'Mark as unread', false],
		[null, 'Mark as unread', false],
		[false, 'Mark as read', true]
	])('offers the other state for is_read %o', async (is_read, name, asked) => {
		answer = { facts: facts({ is_read }), view: view({ document: null }) };
		await read();
		await button(name).click();
		expect(onmark).toHaveBeenCalledExactlyOnceWith(asked);
	});

	it('is at the bottom on a phone, and at the top from 600 px', async () => {
		await browser.viewport(360, 700);
		await read();
		const place = () => button('Mark as unread').element().getBoundingClientRect().top;
		await expect.element(button('Mark as unread')).toBeVisible();
		await expect.element(button('Back')).toBeVisible();
		expect(place()).toBeGreaterThan(600);
		await browser.viewport(700, 700);
		await expect.poll(place).toBeLessThan(60);
		await expect.element(button('Back')).toBeVisible();
		await browser.viewport(1100, 700);
		await expect.element(button('Back')).not.toBeInTheDocument();
	});

	const unread = async (over: Partial<Facts> = {}) => {
		vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout', 'Date'] });
		answer = { facts: facts({ is_read: false, ...over }), view: view({ document: null }) };
		const { screen, reader } = await read();
		await vi.advanceTimersByTimeAsync(0);
		return { screen, reader };
	};

	it('marks as read after 1.5 s, once', async () => {
		const { reader } = await unread();
		await vi.advanceTimersByTimeAsync(1400);
		expect(onmark).not.toHaveBeenCalled();
		await vi.advanceTimersByTimeAsync(100);
		expect(onmark).toHaveBeenCalledExactlyOnceWith(true);
		reader.setRead(true);
		reader.setRead(false);
		await vi.advanceTimersByTimeAsync(5000);
		expect(onmark).toHaveBeenCalledTimes(1);
	});

	it('counts from the opening of the mail on screen, not of the one before', async () => {
		const { reader } = await unread();
		await vi.advanceTimersByTimeAsync(1000);
		reader.open(2);
		await vi.advanceTimersByTimeAsync(1400);
		expect(onmark).not.toHaveBeenCalled();
		await vi.advanceTimersByTimeAsync(100);
		expect(onmark).toHaveBeenCalledExactlyOnceWith(true);
	});

	it.each([
		['read already', { is_read: true }],
		['of unknown state', { is_read: null }],
		['missing', { gone: true }],
		['in the trash', { location: 'trash' as const }]
	])('leaves a mail %s as it is', async (_, over) => {
		await unread(over);
		await vi.advanceTimersByTimeAsync(5000);
		expect(onmark).not.toHaveBeenCalled();
	});

	it('leaves a mail marked by hand in between', async () => {
		const { reader } = await unread();
		await vi.advanceTimersByTimeAsync(500);
		reader.setRead(true);
		await vi.advanceTimersByTimeAsync(0);
		reader.setRead(false);
		await vi.advanceTimersByTimeAsync(5000);
		expect(onmark).not.toHaveBeenCalled();
	});

	it('cancels once the mail is left', async () => {
		const { screen } = await unread();
		await vi.advanceTimersByTimeAsync(500);
		await screen.unmount();
		await vi.advanceTimersByTimeAsync(5000);
		expect(onmark).not.toHaveBeenCalled();
	});
});

describe('the panel of the links', () => {
	const panel = () => browser.getByRole('dialog');
	const clickInMail = async () => {
		await expect.poll(() => document.querySelector('.space.shown')).not.toBeNull();
		frame()!.contentDocument!.querySelector('a')!.click();
		await expect.element(panel()).toBeVisible();
	};

	it('forgets the clicked link once closed, and closes with the mail', async () => {
		const { reader } = await read();
		// The pointer stays where the test before left it, perhaps on an icon button: its
		// tooltip would then open over the panel, and take the Escape.
		await userEvent.hover(heading());
		await expect.poll(frame).not.toBeNull();
		await clickInMail();
		await expect.element(panel()).toMatchTextContent(/The link you clicked/);
		await userEvent.keyboard('{Escape}');
		await expect.element(panel()).not.toBeInTheDocument();
		await button('Links (2)').click();
		await expect.element(panel()).toBeVisible();
		await expect.element(panel()).not.toMatchTextContent(/The link you clicked/);
		reader.open(2);
		await expect.element(panel()).not.toBeInTheDocument();
	});
});

describe('a document that does not come', () => {
	it.each(['/invented/nowhere', 'data:text/html,'])('gives the text for %s', async (url) => {
		answer.view = view({ document: { ...view().document!, url, url_with_images: url } });
		await read();
		await expect.element(text('The formatted mail could not be loaded.')).toBeVisible();
		await expect.element(text(/First line/)).toBeVisible();
		expect(frame()).toBeNull();
		await expect.element(button('Try again')).toBeVisible();
	});
});

describe('the text of a mail', () => {
	const RLO = '\u202e';

	it('is isolated wherever it shows, and no name or address turns another round', async () => {
		answer = {
			facts: facts({
				sender_name: `Bank${RLO} <`,
				sender: `ann${RLO}@example.com`,
				subject: `Subject${RLO}`,
				reason: `Reason${RLO}`,
				summary: `Summary${RLO}`
			}),
			view: view({ links: [{ text: `Text${RLO}`, url: 'https://example.org/x' }] })
		};
		await read();
		await expect.poll(frame).not.toBeNull();
		const who = document.querySelector('.who')!;
		expect(who.textContent).not.toContain(RLO);
		expect([...who.querySelectorAll('bdi')].map((one) => one.textContent)).toEqual([
			'Bank <',
			'ann@example.com'
		]);
		const isolated = () => [...document.querySelectorAll('bdi')].map((one) => one.textContent);
		for (const text of [`Subject${RLO}`, `Reason${RLO}`, `Summary${RLO}`]) {
			expect(isolated()).toContain(text);
		}
		await button('Links (1)').click();
		await expect.element(browser.getByRole('dialog')).toBeVisible();
		expect(isolated()).toContain(`Text${RLO}`);
		expect(isolated()).toContain('https://example.org/x');
	});

	it('isolates each recipient, without its controls', async () => {
		answer = {
			facts: facts({ sent: true, recipients: [`bob${RLO}@example.net`, 'cleo@example.org'] }),
			view: view({ document: null })
		};
		await read();
		await expect.element(browser.getByRole('term').first()).toBeVisible();
		expect(fact('To')).toBe('bob@example.net, cleo@example.org');
		const names = [...document.querySelectorAll('dd bdi')].map((one) => one.textContent);
		expect(names.slice(0, 2)).toEqual(['bob@example.net', 'cleo@example.org']);
	});
});

describe('correcting', () => {
	const filed = () => browser.getByRole('button', { name: /: change the tag$/ });
	const choice = (name: string) => browser.getByRole('menuitemradio', { name, exact: true });
	const item = (name: string) => browser.getByRole('menuitem', { name, exact: true });
	const more = () => button('More actions').click();

	it('opens the tags from the one it has, which is ticked', async () => {
		await read(undefined, tags);
		await expect.element(filed()).toHaveAccessibleName('Work: change the tag');
		await filed().click();
		await expect.element(choice('Work')).toHaveAttribute('aria-checked', 'true');
		await expect.element(choice('Personal')).toHaveAttribute('aria-checked', 'false');
		expect(browser.getByRole('menuitemradio').elements()).toHaveLength(tags.length);
		await choice('Personal').click();
		await vi.waitFor(() => expect(ontag).toHaveBeenCalledWith('personal'));
	});

	it.each<[Partial<Facts>, string]>([
		[{ tag: null }, 'No tag: change the tag'],
		[{ tag: null, sorted: false }, 'Not sorted: change the tag'],
		[{ tag: 'old-one' }, 'old-one: change the tag']
	])('has the button without a known tag: %o', async (over, name) => {
		answer.facts = facts(over);
		await read(undefined, tags);
		await expect.element(filed()).toHaveAccessibleName(name);
	});

	it.each<[string, Partial<Facts>, typeof tags]>([
		['sent', { sent: true }, tags],
		['missing', { gone: true }, tags],
		['read before the tags', {}, []]
	])('leaves plain text for a mail %s', async (_, over, known) => {
		answer.facts = facts(over);
		await read(undefined, known);
		await expect.element(heading()).toHaveTextContent('Invented subject');
		expect(fact('Filed under')).toMatch(/Work/);
		await expect.element(filed()).not.toBeInTheDocument();
	});

	it.each<[Facts['corrected'], string]>([
		[{ from: 'spam', by_claude: true }, 'Corrected by you. Claude had said: Spam.'],
		[{ from: 'spam', by_claude: false }, 'Corrected by you. Before: Spam.'],
		[{ from: null, by_claude: false }, 'Corrected by you. It had no tag.'],
		[{ from: 'old-one', by_claude: true }, 'Corrected by you. Claude had said: a deleted tag.']
	])('says what it was before: %o', async (corrected, said) => {
		answer.facts = facts({ corrected });
		await read(undefined, tags);
		await expect.element(text(said)).toBeVisible();
	});

	it('does not call deleted a tag it does not know yet', async () => {
		answer.facts = facts({ corrected: { from: 'spam', by_claude: true } });
		await read();
		await expect.element(text('Corrected by you. Claude had said: Spam.')).toBeVisible();
	});

	it('shows two tags of the same name', async () => {
		const [first] = tags;
		await read(undefined, [...tags, { ...first, key: 'twin', name: 'Work' }]);
		await filed().click();
		await vi.waitFor(() => expect(choice('Work').elements()).toHaveLength(2));
	});

	it('leaves plain text once the mailbox says that the mail is missing', async () => {
		answer.view = 'missing';
		await read(undefined, tags);
		await expect.element(text('Missing from the mailbox.')).toBeVisible();
		await expect.element(filed()).not.toBeInTheDocument();
	});

	it('closes the tags when the mail changes or goes', async () => {
		const { reader } = await read(undefined, tags);
		await filed().click();
		await expect.element(choice('Work')).toBeVisible();
		reader.open(2);
		await expect.element(filed()).toBeInTheDocument();
		await expect.element(choice('Work')).not.toBeInTheDocument();
		await filed().click();
		await expect.element(choice('Work')).toBeVisible();
		answer.facts = facts({ gone: true });
		reader.reload();
		await expect.element(choice('Work')).not.toBeInTheDocument();
		answer.facts = facts();
		reader.reload();
		await expect.element(filed()).toBeVisible();
		await expect.element(choice('Work')).not.toBeInTheDocument();
	});

	it('says no more that it was corrected once its first tag is back', async () => {
		answer.facts = facts({ corrected: { from: 'spam', by_claude: true } });
		const { reader } = await read(undefined, tags);
		await expect.element(text(/^Corrected by you/)).toBeVisible();
		reader.correct({ tag: 'spam' });
		await expect.element(text(/^Corrected by you/)).not.toBeInTheDocument();
	});

	it('accepts its sender from the menu', async () => {
		await read(undefined, tags);
		await more();
		await item('Always accept the sender').click();
		await vi.waitFor(() => expect(ontrust).toHaveBeenCalledOnce());
	});

	it('leaves the entry disabled on a mail that is not verified', async () => {
		answer.facts = facts({ authenticated: false });
		await read(undefined, tags);
		await more();
		await expect.element(item('Always accept the sender')).toHaveAttribute('aria-disabled', 'true');
	});

	it('clears the phishing flag from its warning', async () => {
		answer.facts = facts({ is_phishing: true, formatted: false });
		await read(undefined, tags);
		await button('Not phishing').click();
		expect(onphishing).toHaveBeenCalledWith(false);
	});

	it.each<Partial<Facts>>([{ sent: true }, { gone: true }])(
		'has no such button where the server refuses it: %o',
		async (over) => {
			answer.facts = facts({ is_phishing: true, formatted: false, ...over });
			await read(undefined, tags);
			await expect.element(text(/This mail looks like phishing/)).toBeVisible();
			await expect.element(button('Not phishing')).not.toBeInTheDocument();
			await more();
			for (const name of ['Not phishing', 'Change tag', 'Confirm spam']) {
				await expect.element(item(name)).toHaveAttribute('aria-disabled', 'true');
			}
		}
	);

	it('reports phishing, and opens the tags, from the menu', async () => {
		await read(undefined, tags);
		await more();
		await item('Report as phishing').click();
		await vi.waitFor(() => expect(onphishing).toHaveBeenCalledWith(true));
		await more();
		await item('Change tag').click();
		await expect.element(choice('Work')).toBeVisible();
	});

	it('leaves out of the statistics, or counts again, whatever the mail but a sent one', async () => {
		answer.facts = facts({ gone: true });
		const { reader } = await read(undefined, tags);
		expect(labels()).not.toContain('Statistics');
		await more();
		await item('Leave out of statistics').click();
		await vi.waitFor(() => expect(onleaveout).toHaveBeenLastCalledWith(true));
		reader.correct({ left_out: true });
		await more();
		await item('Count in statistics').click();
		await vi.waitFor(() => expect(onleaveout).toHaveBeenLastCalledWith(false));
		reader.setPlace({ location: 'sent', folder_path: null });
		await more();
		await expect.element(item('Leave out of statistics')).toHaveAttribute('aria-disabled', 'true');
	});

	it.each([
		['to_reply', 'This mail waits for your reply.', 'Handled', 'inbox'],
		['waiting', 'No reply yet.', 'Stop waiting', 'sent']
	] as const)('says that a mail is %s, and settles it', async (state, text, name, location) => {
		answer.facts = facts({ [state]: true, location, sent: location === 'sent' });
		const { reader } = await read(undefined, tags);
		await vi.waitFor(() => expect(fact('Reply')).toContain(text));
		await button(name).click();
		expect(onsettle).toHaveBeenCalledTimes(1);
		await more();
		await item(name).click();
		await vi.waitFor(() => expect(onsettle).toHaveBeenCalledTimes(2));
		reader.correct({ [state]: false });
		await vi.waitFor(() => expect(labels()).not.toContain('Reply'));
		await more();
		await expect.element(item('Mute the conversation')).toBeVisible();
		expect(item(name).elements()).toHaveLength(0);
	});

	it('confirms a spam of the junk only, once', async () => {
		answer.facts = facts({ location: 'junk', tag: 'spam' });
		const { reader } = await read(undefined, tags);
		await more();
		await item('Confirm spam').click();
		await vi.waitFor(() => expect(onconfirm).toHaveBeenCalledTimes(1));
		expect(labels()).not.toContain('Spam');
		reader.correct({ spam_confirmed: true });
		await vi.waitFor(() => expect(fact('Spam')).toBe('Confirmed by you.'));
		await more();
		await expect.element(item('Confirm spam')).toHaveAttribute('aria-disabled', 'true');
		reader.correct({ spam_confirmed: false });
		await expect.element(item('Confirm spam')).not.toHaveAttribute('aria-disabled', 'true');
		reader.setPlace({ location: 'inbox', folder_path: null });
		await expect.element(item('Confirm spam')).toHaveAttribute('aria-disabled', 'true');
	});

	it('is easy to press on a phone, and small to see', async () => {
		await browser.viewport(360, 740);
		answer.facts = facts({ is_phishing: true, formatted: false });
		await read(undefined, tags);
		for (const one of [filed(), button('Not phishing')]) {
			await expect.element(one).toBeVisible();
			const { height } = one.element().getBoundingClientRect();
			expect(height).toBe(32);
			const area = getComputedStyle(one.element(), '::after');
			expect(parseFloat(area.height)).toBeGreaterThanOrEqual(44);
		}
	});
});

describe('the attachments', () => {
	const file = (over: Partial<Attachment> = {}): Attachment => ({
		id: '1',
		name: 'invented.pdf',
		size: 184_000,
		warning: null,
		download: 'yes',
		in_text: false,
		...over
	});
	const list = (...files: Attachment[]): AttachmentList => ({ files, complete: true });
	const row = (name: string) => browser.getByRole('listitem').filter({ hasText: name });

	it('show their name, their size and why one cannot be downloaded', async () => {
		fetchList.mockResolvedValue(
			list(
				file(),
				file({ id: '2', name: 'macros.xlsm', warning: 'risky_type' }),
				file({ id: '3', name: 'film.mov', size: 61_000_000, download: 'too_large' }),
				file({ id: '4', name: 'Album', size: 300, download: 'cloud_link' }),
				file({ id: '5', name: 'unknown.bin', size: null })
			)
		);
		await read();
		await expect.element(browser.getByRole('list', { name: '5 attachments' })).toBeVisible();
		await expect.element(row('invented.pdf')).toMatchTextContent(/184\skB/);
		await expect
			.element(row('macros.xlsm'))
			.toMatchTextContent('This type of file may contain code.');
		await expect.element(row('film.mov')).toMatchTextContent(/over 50 MB.*61\sMB/);
		await expect.element(row('Album')).toMatchTextContent('A link to a file kept elsewhere');
		await expect.element(row('Album')).not.toMatchTextContent('300');
		await expect.element(row('unknown.bin')).toHaveTextContent('unknown.bin Download');
		const names = [...document.querySelectorAll('li button')].map((one) => one.ariaLabel);
		expect(names).toEqual([
			'Download invented.pdf',
			'Download macros.xlsm',
			'Download unknown.bin'
		]);
	});

	it('leave no trace for a mail without any', async () => {
		await read();
		await expect.poll(() => fetchList.mock.calls).toEqual([[1]]);
		await expect.poll(frame).not.toBeNull();
		expect(document.body.textContent).not.toMatch(/attachment/i);
	});

	it('hold the images of the text that the view did not show', async () => {
		answer.view = view({ shown_images: ['2', '4'] });
		fetchList.mockResolvedValue(
			list(
				file(),
				file({ id: '2', name: 'logo.png', in_text: true }),
				file({ id: '3', name: 'photo.jpg', in_text: true }),
				// Declared as something else, and shown all the same.
				file({ id: '4', name: 'odd.bin' })
			)
		);
		await read();
		await expect.element(browser.getByRole('list', { name: '2 attachments' })).toBeVisible();
		await expect
			.element(row('photo.jpg'))
			.toMatchTextContent('An image of the text, not shown in the mail.');
		await expect.element(row('invented.pdf')).not.toMatchTextContent('An image of the text');
		await expect.element(row('logo.png')).not.toBeInTheDocument();
		await expect.element(row('odd.bin')).not.toBeInTheDocument();
		await button('Download photo.jpg').click();
		await expect.poll(() => prepare.mock.calls).toEqual([[1, '3', false]]);
	});

	it('leave the images of the text out until the view came', async () => {
		fetchList.mockResolvedValue(list(file(), file({ id: '2', name: 'logo.png', in_text: true })));
		await read('view');
		await expect.element(browser.getByRole('heading', { name: '1 attachment' })).toBeVisible();
		await expect.element(row('logo.png')).not.toBeInTheDocument();
	});

	it.each([
		['beside those listed', [file()], /may have other files that cannot be listed/],
		['when none is listed', [], /may have files that cannot be listed/]
	])('say that some may be missing, %s', async (_, files, told) => {
		fetchList.mockResolvedValue({ files, complete: false });
		await read();
		await expect.element(text(told)).toBeVisible();
	});

	it('are not asked for when the mailbox lost the mail', async () => {
		answer.facts = facts({ gone: true });
		await read();
		await expect.element(text(/Missing from the mailbox/)).toBeVisible();
		expect(fetchList).not.toHaveBeenCalled();
	});

	it('say when they are being prepared, and keep the focus', async () => {
		let settle!: (link: { url: string }) => void;
		prepare.mockReturnValue(new Promise((resolve) => (settle = resolve)));
		fetchList.mockResolvedValue(list(file()));
		await read();
		await button('Download invented.pdf').click();
		await expect.element(button('Preparing invented.pdf…')).toHaveTextContent('Preparing…');
		await expect.element(button('Preparing invented.pdf…')).toHaveFocus();
		settle({ url: '/invented' });
		await expect.element(button('Download invented.pdf')).toHaveFocus();
		expect(save.mock.calls).toEqual([['/invented']]);
	});

	it('say why one could not be downloaded', async () => {
		prepare.mockResolvedValue({ error: 'An invented reason.' });
		fetchList.mockResolvedValue(list(file()));
		await read();
		await button('Download invented.pdf').click();
		await expect.poll(() => messages.current?.text).toBe('An invented reason.');
	});

	it('with a warning are asked about first', async () => {
		fetchList.mockResolvedValue(list(file({ name: 'macros.xlsm', warning: 'risky_type' })));
		await read();
		await button('Download macros.xlsm').click();
		const dialog = browser.getByRole('dialog', { name: /^Download .*macros\.xlsm/ });
		await expect
			.element(dialog)
			.toMatchTextContent(
				'This type of file may contain code. Only open it if you are sure of the sender.'
			);
		await expect.element(button('Cancel')).toHaveFocus();
		await userEvent.keyboard('{Enter}');
		await expect.element(dialog).not.toBeInTheDocument();
		expect(prepare).not.toHaveBeenCalled();
		await button('Download macros.xlsm').click();
		await button('Download anyway').click();
		await expect.poll(() => save.mock.calls).toEqual([['/invented']]);
		expect(prepare.mock.calls).toEqual([[1, '1', true]]);
	});

	it('are asked about when the mail turned dangerous since', async () => {
		prepare.mockResolvedValueOnce('confirm');
		fetchList.mockResolvedValue(list(file()));
		await read();
		await button('Download invented.pdf').click();
		await expect
			.element(browser.getByRole('dialog'))
			.toMatchTextContent('This mail looks dangerous.');
		await button('Download anyway').click();
		await expect.poll(() => prepare.mock.calls.at(-1)).toEqual([1, '1', true]);
	});

	it('that could not be listed can be asked for again', async () => {
		fetchList.mockResolvedValueOnce(null).mockResolvedValue(list(file()));
		await read();
		await expect.element(text('The attachments could not be listed.')).toBeVisible();
		// The mail itself is there.
		await expect.poll(frame).not.toBeNull();
		await button('Try again').click();
		await expect.element(browser.getByRole('heading', { name: '1 attachment' })).toHaveFocus();
	});

	it('of a mail too large say so, without a useless retry', async () => {
		fetchList.mockResolvedValue('too_large');
		await read();
		await expect.element(text(/too large for its attachments/)).toBeVisible();
		expect(document.body.textContent).not.toContain('Try again');
	});

	it('of a mail its mailbox lost say so, also without a formatted view', async () => {
		answer.facts = facts({ formatted: false });
		fetchList.mockResolvedValue('missing');
		await read();
		await expect.element(text('This mail is no longer in its mailbox.')).toBeVisible();
	});

	it('keep their warning when they cannot be downloaded here', async () => {
		fetchList.mockResolvedValue(
			list(file({ name: 'Album', warning: 'dangerous_mail', download: 'cloud_link' }))
		);
		await read();
		await expect.element(row('Album')).toMatchTextContent('This mail looks dangerous.');
		await expect.element(row('Album')).toMatchTextContent('A link to a file kept elsewhere');
	});

	it('show without waiting for the document', async () => {
		fetchList.mockResolvedValue(list(file()));
		await read('view');
		await expect.element(button('Download invented.pdf')).toBeVisible();
		expect(frame()).toBeNull();
	});

	it('show a whole name, without what could turn it round', async () => {
		const name = `${'a'.repeat(120)}\u202efdp.exe`;
		fetchList.mockResolvedValue(list(file({ name })));
		await browser.viewport(360, 740);
		await read();
		await expect.element(button(`Download ${'a'.repeat(120)}fdp.exe`)).toBeVisible();
		expect(document.documentElement.scrollWidth).toBeLessThanOrEqual(360);
		expect(document.querySelector('li')!.textContent).not.toContain('\u202e');
	});

	it('are read for the mail where one stops, not for those passed over', async () => {
		const { reader } = await read();
		await expect.poll(() => fetchList.mock.calls).toEqual([[1]]);
		for (const id of [2, 3, 4]) {
			reader.open(id);
			// Its facts come before the next key.
			await expect.poll(() => reader.facts?.id).toBe(id);
		}
		await expect.poll(() => fetchList.mock.calls).toEqual([[1], [4]]);
	});

	it('are listed again once the server knows that the mail is dangerous', async () => {
		fetchList.mockResolvedValueOnce(list(file()));
		fetchList.mockResolvedValue(list(file({ warning: 'dangerous_mail' })));
		const { reader } = await read();
		await expect.element(button('Download invented.pdf')).toBeVisible();
		// Shown before it is stored: an answer now could still be the old one.
		reader.correct({ is_phishing: true });
		await tick();
		expect(fetchList).toHaveBeenCalledOnce();
		answer.facts = facts({ is_phishing: true, formatted: false });
		reader.reload();
		await expect.element(row('invented.pdf')).toMatchTextContent('This mail looks dangerous.');
		expect(fetchList).toHaveBeenCalledTimes(2);
	});

	it('take their question away with the mail', async () => {
		fetchList.mockResolvedValue(list(file({ warning: 'risky_type' })));
		const { reader } = await read();
		await button('Download invented.pdf').click();
		await expect.element(browser.getByRole('dialog')).toBeVisible();
		reader.open(2);
		await expect.element(browser.getByRole('dialog')).not.toBeInTheDocument();
		expect(prepare).not.toHaveBeenCalled();
	});

	it.each([
		['files', '3 attachments'],
		['a word on those missing', null]
	])('that come late, %s, leave the text in place once scrolled', async (_, name) => {
		answer.facts = facts({ formatted: false, text: 'Invented line.\n'.repeat(200) });
		let settle!: (files: AttachmentList) => void;
		fetchList.mockReturnValue(new Promise((resolve) => (settle = resolve)));
		await read();
		const line = () => document.querySelector('.text')!.getBoundingClientRect().top;
		await expect.poll(() => document.querySelector('.text')).not.toBeNull();
		window.scrollTo(0, 400);
		const before = line();
		const files = [file(), file({ id: '2' }), file({ id: '3' })];
		settle(name ? list(...files) : { files: [], complete: false });
		const added = name ? browser.getByRole('list', { name }) : text(/may have files/);
		await expect.element(added).toBeInTheDocument();
		await expect.poll(() => Math.abs(line() - before)).toBeLessThan(2);
		expect(window.scrollY).toBeGreaterThan(400);
		window.scrollTo(0, 0);
	});
});

describe('the conversation', () => {
	type Mail = Awaited<ReturnType<ConversationDeps['fetch']>> & object;
	const one = (over: object) => ({ ...facts(), preview: '', summary: null, ...over });
	const thread = (...mails: object[]) =>
		({ mails: mails.map(one), total: mails.length }) as unknown as Mail;
	const title = (count: number) =>
		browser.getByRole('heading', { level: 2, name: `Conversation, ${count} mails` });
	const items = () => browser.getByRole('list', { name: /^Conversation/ }).getByRole('listitem');

	const three = () =>
		thread(
			{ id: 3, location: 'archive', summary: 'An older summary.', preview: 'Not this' },
			{ id: 4, sent: true, location: 'sent', preview: 'My invented answer' },
			{ id: 1, summary: 'The open one.' }
		);

	it('is absent for a mail alone', async () => {
		fetchConversation.mockResolvedValue(thread({ id: 1 }));
		await read();
		await expect.poll(frame).not.toBeNull();
		expect(labels()).not.toContain('Conversation');
		await expect.element(browser.getByText(/^Conversation/)).not.toBeInTheDocument();
	});

	it('says who wrote, where the mail is and what it says, and marks the open one', async () => {
		fetchConversation.mockResolvedValue(three());
		await read();
		await expect.element(title(3)).toBeVisible();
		await expect
			.element(items().nth(0))
			.toMatchTextContent(/Ann Invented.*Archive.*An older summ/s);
		await expect.element(items().nth(1)).toMatchTextContent(/^\s*You.*My invented answer/s);
		await expect.element(items().nth(1)).not.toMatchTextContent(/Sent/);
		const open = items().nth(2);
		await expect.element(open).toMatchTextContent(/Open mail/);
		await expect.element(open).not.toMatchTextContent(/Inbox/);
		expect(open.element().querySelector('button')).toBeNull();
		expect(open.element().querySelector('[aria-current="true"]')).not.toBeNull();
		await expect.element(items().nth(0)).toMatchTextContent(/Jan 5/);
		await expect.element(items().nth(0)).not.toMatchTextContent(/Not this/);
		await expect.element(text(/newest are shown/)).not.toBeInTheDocument();
		await items().nth(1).getByRole('button').click();
		expect(onopen.mock.calls).toEqual([[4]]);
	});

	it('names a folder, a mail without an address, phishing and a missing mail', async () => {
		fetchConversation.mockResolvedValue(
			thread(
				{ id: 2, location: 'folder', folder_path: 'Clients/Acme', sender_name: null, sender: null },
				{ id: 3, location: 'junk', is_phishing: true, gone: true },
				{ id: 1, summary: '<b>not bold</b>' }
			)
		);
		await read();
		await expect.element(items().nth(0)).toMatchTextContent(/\(unknown sender\).*Clients\/Acme/s);
		await expect.element(items().nth(1)).toMatchTextContent(/Phishing.*Missing.*Junk/s);
		await expect.element(browser.getByText('<b>not bold</b>')).toBeVisible();
	});

	it('names an address alone, without what turns a text round, and where a sent mail went', async () => {
		fetchConversation.mockResolvedValue(
			thread(
				{ id: 2, sender_name: null, location: 'folder', folder_path: 'Cli\u202eents' },
				{ id: 3, sender_name: 'An\u202en' },
				{ id: 4, sent: true, location: 'trash' },
				{ id: 1 }
			)
		);
		await read();
		await expect.element(items().nth(0)).toMatchTextContent(/ann@example\.com.*Clients/s);
		await expect.element(items().nth(1)).toMatchTextContent(/Ann/);
		await expect.element(items().nth(2)).toMatchTextContent(/You.*Trash/s);
	});

	it('that comes late leaves the text in place once scrolled', async () => {
		answer.facts = facts({ formatted: false, text: 'Invented line.\n'.repeat(200) });
		let settle!: (thread: Mail) => void;
		fetchConversation.mockReturnValue(new Promise((resolve) => (settle = resolve)));
		await read();
		const line = () => document.querySelector('.text')!.getBoundingClientRect().top;
		await expect.poll(() => document.querySelector('.text')).not.toBeNull();
		window.scrollTo(0, 400);
		const before = line();
		settle(three());
		await expect.element(title(3)).toBeInTheDocument();
		await expect.poll(() => Math.abs(line() - before)).toBeLessThan(2);
		expect(window.scrollY).toBeGreaterThan(400);
		window.scrollTo(0, 0);
	});

	it('leads to the mails from the facts, beside the mute', async () => {
		answer.facts = facts({ muted: true });
		fetchConversation.mockResolvedValue(three());
		await read();
		await button('See the 3 mails').click();
		await expect.element(title(3)).toHaveFocus();
		expect(labels().filter((label) => label === 'Conversation')).toHaveLength(1);
		expect(fact('Conversation')).toMatch(/muted.*See the 3 mails/is);
	});

	it('says that only the newest are shown', async () => {
		fetchConversation.mockResolvedValue({ ...three(), total: 240 });
		await read();
		await expect.element(title(240)).toBeVisible();
		await expect.element(text('Only the 3 newest are shown.')).toBeVisible();
	});

	it('says that it failed, tries again, and gives the focus to its title', async () => {
		fetchConversation.mockResolvedValue(null);
		await read();
		await expect.element(text('The conversation could not be loaded.')).toBeVisible();
		await expect.poll(frame).not.toBeNull();
		fetchConversation.mockResolvedValue(three());
		await button('Try again').click();
		await expect.element(title(3)).toHaveFocus();
	});

	it('says that it tries again, and leaves the focus where the user went', async () => {
		fetchConversation.mockResolvedValue(null);
		await read();
		await expect.element(button('Try again')).toBeVisible();
		await expect.poll(frame).not.toBeNull();
		let settle!: (thread: Mail) => void;
		fetchConversation.mockReturnValue(new Promise((resolve) => (settle = resolve)));
		await button('Try again').click();
		await expect
			.element(button('Loading the conversation…'))
			.toHaveAttribute('aria-disabled', 'true');
		(button('Archive').element() as HTMLElement).focus();
		settle(three());
		await expect.element(title(3)).toBeVisible();
		await expect.element(button('Archive')).toHaveFocus();
	});

	it('gives the focus to the subject when the new try finds the mail alone', async () => {
		fetchConversation.mockResolvedValue(null);
		await read();
		await expect.element(button('Try again')).toBeVisible();
		await expect.poll(frame).not.toBeNull();
		fetchConversation.mockResolvedValue(thread({ id: 1 }));
		await button('Try again').click();
		await expect.element(heading()).toHaveFocus();
	});

	it('does not wait for the document, and is not asked before the facts', async () => {
		fetchConversation.mockResolvedValue(three());
		const { screen } = await read('facts');
		await expect.element(heading()).toHaveTextContent('Loading the mail…');
		expect(fetchConversation).not.toHaveBeenCalled();
		await screen.unmount();
		await read('view');
		await expect.element(title(3)).toBeVisible();
	});

	it('is easy to press on a phone', async () => {
		await browser.viewport(360, 740);
		fetchConversation.mockResolvedValue(three());
		await read();
		await expect.element(title(3)).toBeVisible();
		const { height } = items().nth(1).getByRole('button').element().getBoundingClientRect();
		expect(height).toBeGreaterThanOrEqual(44);
	});
});

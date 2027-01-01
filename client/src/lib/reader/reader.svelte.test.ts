import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { createReader, type Facts, type ReaderDeps, type View } from './reader.svelte';

const facts = (over: Partial<Facts> = {}): Facts => ({
	id: 1,
	account_id: 1,
	received_at: '2026-01-05T09:00:00Z',
	sender: 'ann@example.com',
	sender_name: 'Ann',
	recipients: ['bob@example.com'],
	subject: 'Invented subject',
	location: 'inbox',
	folder_path: null,
	sent: false,
	tag: 'work',
	sorted: true,
	is_phishing: false,
	is_read: false,
	locked: false,
	muted: false,
	gone: false,
	spam_confirmed: false,
	left_out: false,
	to_reply: false,
	waiting: false,
	gone_since: null,
	summary: null,
	reason: null,
	authenticated: true,
	text: 'Invented text',
	text_truncated: false,
	formatted: true,
	corrected: null,
	...over
});

const view = (over: Partial<View> = {}, token = 'a'): View => ({
	document: {
		url: `/api/v1/mail-views/document?t=${token}`,
		url_with_images: `/api/v1/mail-views/document?t=${token}&images=1`,
		expires_at: '2026-01-05T09:10:00Z'
	},
	load_images: false,
	remote_images: 2,
	shown_images: [],
	links: [],
	truncated: false,
	...over
});

/** A promise the test settles when it likes. */
function later<T>() {
	let resolve!: (value: T) => void;
	const promise = new Promise<T>((done) => (resolve = done));
	return { promise, resolve };
}

type Call<T> = { id: number; resolve: (value: T) => void };
let asked: {
	facts: Call<Facts | 'missing' | null>[];
	view: Call<View | 'refused' | 'missing' | null>[];
};
let clock: number;

const deps: ReaderDeps = {
	fetchFacts(id) {
		const call = later<Facts | 'missing' | null>();
		asked.facts.push({ id, resolve: call.resolve });
		return call.promise;
	},
	openView(id) {
		const call = later<View | 'refused' | 'missing' | null>();
		asked.view.push({ id, resolve: call.resolve });
		return call.promise;
	},
	now: () => clock
};

beforeEach(() => {
	vi.useFakeTimers();
	asked = { facts: [], view: [] };
	clock = 0;
});
afterEach(() => vi.useRealTimers());

/** Lets answers and timers run. */
async function pass(ms = 0) {
	clock += ms;
	await vi.advanceTimersByTimeAsync(ms);
}
async function answerFacts(value: Facts | 'missing' | null, at = asked.facts.length - 1) {
	asked.facts[at].resolve(value);
	await pass();
}
async function answerView(value: View | 'refused' | 'missing' | null, at = asked.view.length - 1) {
	asked.view[at].resolve(value);
	await pass();
}
async function opened(
	over: Partial<Facts> = {},
	answer: View | 'refused' | 'missing' | null = view()
) {
	const reader = createReader(deps);
	reader.open(1);
	await answerFacts(facts(over));
	if (asked.view.length > 0) await answerView(answer);
	return reader;
}

describe('the images of the text shown', () => {
	const shown = view({ shown_images: ['1.2'] });

	it('are known once the view came, and stay with the plain text', async () => {
		const reader = createReader(deps);
		reader.open(1);
		expect(reader.shownImages).toBeNull();
		await answerFacts(facts());
		expect(reader.shownImages).toBeNull();
		await answerView(shown);
		expect(reader.shownImages).toEqual(['1.2']);
		reader.togglePlain();
		expect(reader.shownImages).toEqual(['1.2']);
	});

	it('are none without a document', async () => {
		for (const answer of ['refused', 'missing', null] as const) {
			expect((await opened({}, answer)).shownImages).toEqual([]);
			asked = { facts: [], view: [] };
		}
		expect((await opened({ formatted: false })).shownImages).toEqual([]);
	});

	it('are none when the document could not be loaded, or must leave', async () => {
		const failed = await opened({}, shown);
		failed.documentFailed();
		expect(failed.shownImages).toEqual([]);
		asked = { facts: [], view: [] };
		const flagged = await opened({}, shown);
		flagged.correct({ tag: null, is_phishing: true });
		expect(flagged.shownImages).toEqual([]);
	});
});

describe('the states', () => {
	it('is closed until a mail opens, and after it closes', async () => {
		const reader = createReader(deps);
		expect(reader.state).toBe('closed');
		reader.open(1);
		expect(reader.state).toBe('loading');
		expect(reader.body).toBe('loading');
		reader.open(null);
		expect(reader.state).toBe('closed');
		expect(reader.id).toBeNull();
		await answerFacts(facts());
		expect(reader.facts).toBeNull();
		expect(asked.view).toHaveLength(0);
	});

	it('shows the facts, then the document once the view is there', async () => {
		const reader = createReader(deps);
		reader.open(1);
		await answerFacts(facts());
		expect(reader.state).toBe('ready');
		expect(reader.body).toBe('loading');
		await answerView(view());
		expect(reader.body).toBe('document');
		expect(reader.source).toBe('/api/v1/mail-views/document?t=a');
		expect(reader.images).toBe('blocked');
		expect(reader.notice).toBeNull();
	});

	it('keeps the text, and says that only text is allowed, without reading the mailbox', async () => {
		const reader = await opened({ formatted: false });
		expect(asked.view).toHaveLength(0);
		expect(reader.body).toBe('text');
		expect(reader.notice).toBe('refused');
		expect(reader.source).toBeNull();
	});

	it('keeps the text of a mail missing from the mailbox, without asking for it', async () => {
		const reader = await opened({ gone: true });
		expect(asked.view).toHaveLength(0);
		expect([reader.body, reader.notice, reader.gone]).toEqual(['text', null, true]);
	});

	it('says that a mail has nothing to show', async () => {
		const reader = await opened({ text: null }, view({ document: null }));
		expect(reader.body).toBe('empty');
		expect(reader.notice).toBeNull();
	});

	it('shows the text of a mail without HTML', async () => {
		const reader = await opened({}, view({ document: null }));
		expect([reader.body, reader.notice, reader.images]).toEqual(['text', null, 'none']);
	});

	it('says that the HTML is out of reach, and tries again', async () => {
		const reader = await opened({}, null);
		expect([reader.body, reader.notice]).toEqual(['text', 'failed']);
		reader.retry();
		expect(reader.body).toBe('loading');
		await pass();
		await answerView(view());
		expect([reader.body, reader.notice]).toEqual(['document', null]);
		expect(asked.facts).toHaveLength(1);
	});

	it.each([
		['refused', 'refused', false],
		['missing', null, true]
	] as const)('falls back on the text when the view is %s', async (answer, notice, gone) => {
		const reader = await opened({}, answer);
		expect([reader.body, reader.notice, reader.gone]).toEqual(['text', notice, gone]);
		// The facts may have changed with it.
		expect(asked.facts).toHaveLength(2);
		await answerFacts(facts(answer === 'refused' ? { is_phishing: true, formatted: false } : {}));
		expect(asked.view).toHaveLength(1);
		expect(reader.body).toBe('text');
	});

	it('says that a mail no longer exists', async () => {
		const reader = createReader(deps);
		reader.open(1);
		await answerFacts('missing');
		expect([reader.state, reader.facts]).toEqual(['missing', null]);
		expect(asked.view).toHaveLength(0);
	});

	it('says that the facts are out of reach, and tries again', async () => {
		const reader = createReader(deps);
		reader.open(1);
		await answerFacts(null);
		expect(reader.state).toBe('failed');
		reader.retry();
		expect(reader.state).toBe('loading');
		await answerFacts(facts());
		expect(reader.state).toBe('ready');
	});
});

describe('going fast through the list', () => {
	it('keeps the last mail, whatever the order of the answers', async () => {
		for (const order of [
			[0, 1, 2],
			[2, 1, 0],
			[1, 2, 0],
			[2, 0, 1]
		]) {
			asked = { facts: [], view: [] };
			const reader = createReader(deps);
			for (const id of [1, 2, 3]) reader.open(id);
			for (const at of order) await answerFacts(facts({ id: asked.facts[at].id }), at);
			await pass(300);
			expect(reader.facts?.id).toBe(3);
			expect(asked.view.map((call) => call.id)).toEqual([3]);
		}
	});

	it('drops the view of a mail no longer open', async () => {
		const reader = await opened({}, view());
		reader.open(2);
		await answerFacts(facts({ id: 2 }));
		await pass(300);
		reader.open(3);
		await answerFacts(facts({ id: 3 }));
		await answerView(view({}, 'late'), 1);
		expect(reader.body).toBe('loading');
		expect(reader.view).toBeNull();
		await pass(300);
		await answerView(view({}, 'c'));
		expect(reader.source).toContain('t=c');
	});

	it('asks for the view at once for a first mail, 300 ms after for the next ones', async () => {
		const reader = createReader(deps);
		reader.open(1);
		await answerFacts(facts());
		expect(asked.view).toHaveLength(1);
		reader.open(2);
		await pass(100);
		await answerFacts(facts({ id: 2 }));
		await pass(199);
		expect(asked.view).toHaveLength(1);
		await pass(1);
		expect(asked.view).toHaveLength(2);
		// Facts that come after the delay wait no more.
		reader.open(3);
		await pass(400);
		await answerFacts(facts({ id: 3 }));
		expect(asked.view).toHaveLength(3);
		// Closing in between opens the next one at once again.
		reader.open(null);
		reader.open(4);
		await answerFacts(facts({ id: 4 }));
		expect(asked.view).toHaveLength(4);
	});

	it('does not ask for the view of a mail left within the 300 ms', async () => {
		const reader = await opened();
		reader.open(2);
		await answerFacts(facts({ id: 2 }));
		reader.open(null);
		await pass(1000);
		expect(asked.view).toHaveLength(1);
	});

	it('does nothing when the open mail is opened again', async () => {
		const reader = await opened();
		reader.open(1);
		expect(asked.facts).toHaveLength(1);
		expect(reader.body).toBe('document');
	});
});

describe('remote images', () => {
	it('shows them at once for a trusted sender', async () => {
		const reader = await opened({}, view({ load_images: true }));
		expect(reader.source).toContain('images=1');
		expect(reader.images).toBe('shown');
	});

	it('has none to show without their address, whatever load_images says', async () => {
		const reader = await opened(
			{},
			view({
				load_images: true,
				remote_images: 0,
				document: { url: '/plain', url_with_images: null, expires_at: '2026-01-05T09:10:00Z' }
			})
		);
		expect([reader.source, reader.images]).toEqual(['/plain', 'none']);
	});

	it('asks for the view again before it shows them', async () => {
		const reader = await opened();
		const done = reader.loadImages();
		expect(reader.loadingImages).toBe(true);
		// The document stays on screen meanwhile, without its images.
		expect([reader.body, reader.images]).toEqual(['document', 'blocked']);
		expect(asked.view).toHaveLength(2);
		await answerView(view({}, 'b'));
		expect(await done).toBe(true);
		expect(reader.source).toBe('/api/v1/mail-views/document?t=b&images=1');
		expect([reader.images, reader.loadingImages]).toEqual(['shown', false]);
	});

	it('keeps the document when they cannot be loaded, and says so', async () => {
		const reader = await opened();
		const done = reader.loadImages();
		await answerView(null);
		expect(await done).toBe(false);
		expect([reader.body, reader.images, reader.notice]).toEqual(['document', 'blocked', null]);
	});

	it.each([
		['refused', 'refused'],
		['missing', null]
	] as const)('drops the document when the view became %s', async (answer, notice) => {
		const reader = await opened();
		const done = reader.loadImages();
		await answerView(answer);
		await done;
		expect([reader.body, reader.notice, reader.source]).toEqual(['text', notice, null]);
	});

	it('drops the answer once another mail is open', async () => {
		const reader = await opened();
		const done = reader.loadImages();
		reader.open(2);
		await answerView(view({}, 'late'));
		expect(await done).toBe(true);
		expect([reader.view, reader.loadingImages]).toEqual([null, false]);
	});
});

describe('plain text', () => {
	it('switches to the text and back, until the next mail', async () => {
		const reader = await opened();
		reader.togglePlain();
		expect([reader.plain, reader.body, reader.source]).toEqual([true, 'text', null]);
		reader.togglePlain();
		expect([reader.plain, reader.body]).toEqual([false, 'document']);
		expect(asked.view).toHaveLength(1);
		reader.togglePlain();
		reader.open(2);
		expect(reader.plain).toBe(false);
	});

	it.each([
		['the view is old', view(), 5 * 60_000],
		['its remote images show', view({ load_images: true }), 0]
	])('asks for the view again on the way back when %s', async (_, first, wait) => {
		const reader = await opened({}, first);
		reader.togglePlain();
		await pass(wait);
		reader.togglePlain();
		expect([reader.body, reader.source]).toEqual(['loading', null]);
		await answerView(view({}, 'b'));
		expect(reader.source).toContain('t=b');
	});

	it('keeps the images asked for on the way back', async () => {
		const reader = await opened();
		const done = reader.loadImages();
		await answerView(view());
		await done;
		reader.togglePlain();
		reader.togglePlain();
		await answerView(view({}, 'b'));
		expect(reader.source).toBe('/api/v1/mail-views/document?t=b&images=1');
	});
});

describe('following the server', () => {
	it('reads the facts again, and keeps the document', async () => {
		const reader = await opened();
		reader.reload();
		await answerFacts(facts({ is_read: true }));
		expect(reader.facts?.is_read).toBe(true);
		expect([reader.body, asked.view.length]).toEqual(['document', 1]);
	});

	it('takes the document off at once when the mail may only be text', async () => {
		const reader = await opened();
		reader.reload();
		await answerFacts(facts({ is_phishing: true, formatted: false }));
		expect([reader.body, reader.notice, reader.source]).toEqual(['text', 'refused', null]);
		// Flag removed: the document is asked for anew.
		reader.reload();
		await answerFacts(facts());
		await answerView(view({}, 'b'));
		expect(reader.source).toContain('t=b');
	});

	it('drops a view on its way for a mail flagged meanwhile', async () => {
		const reader = createReader(deps);
		reader.open(1);
		await answerFacts(facts());
		reader.reload();
		await answerFacts(facts({ formatted: false }));
		await answerView(view());
		expect([reader.body, reader.source]).toEqual(['text', null]);
	});

	it('keeps what it shows when the facts cannot be read again', async () => {
		const reader = await opened();
		reader.reload();
		await answerFacts(null);
		expect([reader.state, reader.body]).toEqual(['ready', 'document']);
	});

	it('says when the mail is gone for good', async () => {
		const reader = await opened();
		reader.reload();
		await answerFacts('missing');
		expect([reader.state, reader.source]).toEqual(['missing', null]);
	});

	it('takes the latest facts, whatever the order of the answers', async () => {
		const reader = createReader(deps);
		reader.open(1);
		reader.reload();
		await answerFacts(facts({ subject: 'Newer' }), 1);
		await answerFacts(facts({ subject: 'Older' }), 0);
		expect(reader.facts?.subject).toBe('Newer');
	});

	it('takes older facts when the newer request failed', async () => {
		const reader = createReader(deps);
		reader.open(1);
		reader.reload();
		await answerFacts(null, 1);
		await answerFacts(facts(), 0);
		expect(reader.state).toBe('ready');
	});

	it('shows a choice of read or unread at once', async () => {
		const reader = await opened();
		reader.setRead(true);
		expect(reader.facts?.is_read).toBe(true);
	});

	it('reloads nothing while closed', () => {
		createReader(deps).reload();
		expect(asked.facts).toHaveLength(0);
	});
});

describe('a document that does not load', () => {
	it('gives the text, and asks for a new view to try again', async () => {
		const reader = await opened();
		reader.documentFailed();
		expect([reader.body, reader.notice, reader.source]).toEqual(['text', 'failed', null]);
		reader.retry();
		expect(reader.body).toBe('loading');
		await pass();
		expect(asked.view).toHaveLength(2);
		await answerView(view({}, 'new'));
		expect(reader.source).toContain('t=new');
	});

	it('says nothing once the document has left the screen', async () => {
		const reader = await opened();
		reader.togglePlain();
		reader.documentFailed();
		expect(reader.notice).toBeNull();
	});
});

describe('the images button', () => {
	it('is free again when the answer it waited for is dropped', async () => {
		const reader = await opened();
		const done = reader.loadImages();
		reader.togglePlain();
		await pass(5 * 60_000);
		// The view is old by then: it is asked for anew, and the first request forgotten.
		reader.togglePlain();
		await answerView(view({}, 'late'), 1);
		await done;
		await answerView(view({}, 'b'));
		expect(reader.loadingImages).toBe(false);
		expect(reader.images).toBe('blocked');
	});
});

describe('requests that cross', () => {
	it('waits for the newer facts when an older request fails', async () => {
		const reader = createReader(deps);
		reader.open(1);
		reader.reload();
		await answerFacts(null, 0);
		expect(reader.state).toBe('loading');
		await answerFacts(facts(), 1);
		expect(reader.state).toBe('ready');
	});

	it('asks once for the images, however many presses', async () => {
		const reader = await opened();
		void reader.loadImages();
		await expect(reader.loadImages()).resolves.toBe(true);
		expect(asked.view).toHaveLength(2);
	});
});

describe('a correction', () => {
	const settle = () => vi.waitFor(() => {});

	it('takes the document away at once when it says phishing', async () => {
		const reader = createReader(deps);
		reader.open(1);
		asked.facts[0].resolve(facts());
		await vi.waitFor(() => expect(asked.view).toHaveLength(1));
		asked.view[0].resolve(view());
		await vi.waitFor(() => expect(reader.body).toBe('document'));
		reader.correct({ is_phishing: true });
		expect([reader.body, reader.notice]).toEqual(['text', 'refused']);
		// An answer older than the choice, which the page lays over it.
		reader.reload();
		asked.facts[1].resolve(facts({ is_phishing: true, formatted: true }));
		await settle();
		expect(reader.body).toBe('text');
		expect(asked.view).toHaveLength(1);
		// Taken back: only the server says that the mail may show again.
		reader.correct({ is_phishing: false });
		expect(reader.body).toBe('text');
		reader.reload();
		asked.facts[2].resolve(facts());
		await vi.waitFor(() => expect(asked.view).toHaveLength(2));
	});

	it('leaves the document for another tag, and does nothing without a mail', async () => {
		const reader = createReader(deps);
		reader.correct({ tag: 'personal' });
		expect(reader.facts).toBeNull();
		reader.open(1);
		asked.facts[0].resolve(facts());
		await vi.waitFor(() => expect(asked.view).toHaveLength(1));
		asked.view[0].resolve(view());
		await vi.waitFor(() => expect(reader.body).toBe('document'));
		reader.correct({ tag: 'personal', is_phishing: false });
		expect(reader.facts?.tag).toBe('personal');
		expect(reader.body).toBe('document');
	});

	it('is no longer confirmed as spam out of the junk', async () => {
		const reader = createReader(deps);
		reader.open(1);
		asked.facts[0].resolve(facts({ location: 'junk', spam_confirmed: true }));
		await vi.waitFor(() => expect(reader.facts?.spam_confirmed).toBe(true));
		reader.setPlace({ location: 'inbox', folder_path: null });
		expect(reader.facts?.spam_confirmed).toBe(false);
	});
});

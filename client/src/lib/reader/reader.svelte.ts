/** The open mail: its facts, then its view. Late answers are dropped. */
import type { components } from '../api/schema';
import type { Choice } from '../inbox/list.svelte';
import { placedAt, type Place } from '../moves/moves';

type Schemas = components['schemas'];
export type Facts = Schemas['MailDetailDto'];
export type View = Schemas['MailViewDto'];

export interface ReaderDeps {
	/** `null` (or a throw) means that it failed. */
	fetchFacts(id: number): Promise<Facts | 'missing' | null>;
	/** `refused`: text only. `missing`: not in the mailbox any more. */
	openView(id: number): Promise<View | 'refused' | 'missing' | null>;
	now(): number;
}

/** Going fast through the list reads no mailbox. */
const VIEW_DELAY_MS = 300;
/** A view the server gives has at least this left to live. */
const VIEW_FRESH_MS = 5 * 60_000;

type ViewStatus = 'none' | 'waiting' | 'done' | 'refused' | 'failed' | 'missing';

export function createReader(deps: ReaderDeps) {
	let id = $state<number | null>(null);
	let facts = $state.raw<Facts | null>(null);
	/** What the server last said, not what a correction shows before it is stored. */
	let formatted = $state<boolean | null>(null);
	let missing = $state(false);
	let failed = $state(false);
	let view = $state.raw<View | null>(null);
	let viewStatus = $state<ViewStatus>('none');
	/** The remote images were asked for, or the sender is trusted. */
	let wantImages = $state(false);
	let plain = $state(false);
	let loadingImages = $state(false);

	/** Counts the openings: an answer to an earlier one is dropped. */
	let opening = 0;
	let factsAsked = 0;
	let factsApplied = 0;
	let viewAsked = 0;
	let openedAt = 0;
	/** Another mail was open: the view waits. */
	let delayed = false;
	let receivedAt = 0;
	let timer: ReturnType<typeof setTimeout> | undefined;

	function dropView() {
		viewAsked++;
		clearTimeout(timer);
		view = null;
		viewStatus = 'none';
		loadingImages = false;
	}

	/** Text only: a mail flagged here is not to be trusted, whatever an older answer allows. */
	function hideDocument() {
		if (facts?.formatted && facts.is_phishing) facts = { ...facts, formatted: false };
		dropView();
	}

	async function fetchFacts(): Promise<void> {
		const from = opening;
		const asked = ++factsAsked;
		const answer = await deps.fetchFacts(id!).catch(() => null);
		if (from !== opening) return;
		if (answer === null) {
			// What is on screen stays; an older request may still bring the facts.
			if (!facts && !missing && asked === factsAsked) failed = true;
			return;
		}
		if (asked < factsApplied) return;
		factsApplied = asked;
		failed = false;
		missing = answer === 'missing';
		if (answer === 'missing') {
			facts = null;
			dropView();
			return;
		}
		facts = answer;
		formatted = answer.formatted;
		// Flagged or moved to junk meanwhile: the document leaves at once.
		if (!answer.formatted || answer.is_phishing) hideDocument();
		schedule();
	}

	/** Asks for the view when the facts call for one. */
	function schedule(): void {
		if (!facts?.formatted || facts.gone || viewStatus !== 'none') return;
		viewStatus = 'waiting';
		// An answer that `loadImages` waits for is dropped from here.
		loadingImages = false;
		const wait = delayed ? openedAt + VIEW_DELAY_MS - deps.now() : 0;
		if (wait > 0) timer = setTimeout(() => void ask(), wait);
		else void ask();
	}

	async function request() {
		const asked = ++viewAsked;
		const answer = await deps.openView(id!).catch(() => null);
		return { current: asked === viewAsked, answer };
	}

	function take(answer: View | 'refused' | 'missing'): void {
		if (answer === 'refused' || answer === 'missing') {
			view = null;
			viewStatus = answer;
			// The facts may have changed with it.
			void fetchFacts();
			return;
		}
		view = answer;
		viewStatus = 'done';
		receivedAt = deps.now();
		wantImages ||= answer.load_images;
	}

	async function ask(): Promise<void> {
		const { current, answer } = await request();
		if (!current) return;
		if (answer === null) viewStatus = 'failed';
		else take(answer);
	}

	const body = (): 'loading' | 'document' | 'text' | 'empty' => {
		if (!facts) return 'loading';
		if (!plain) {
			if (viewStatus === 'done' && view?.document) return 'document';
			if (viewStatus === 'waiting') return 'loading';
		}
		return facts.text === null ? 'empty' : 'text';
	};

	const withImages = () => view?.document?.url_with_images ?? null;

	return {
		open(next: number | null): void {
			if (next === id) return;
			opening++;
			delayed = id !== null;
			id = next;
			facts = null;
			formatted = null;
			missing = failed = plain = wantImages = false;
			dropView();
			openedAt = deps.now();
			if (next !== null) void fetchFacts();
		},
		/** `mails_changed`: the facts only. */
		reload(): void {
			if (id !== null) void fetchFacts();
		},
		/** The address of the view gave no document: the server may have forgotten it. */
		documentFailed(): void {
			if (body() === 'document') viewStatus = 'failed';
		},
		/** What failed: the facts, or the view. */
		retry(): void {
			if (failed) {
				failed = false;
				void fetchFacts();
			} else if (viewStatus === 'failed') {
				viewStatus = 'none';
				delayed = false;
				schedule();
			}
		},
		/**
		 * Asks for the view again, which gives the server new time for the images, then shows
		 * them. `false` when it failed: the document stays without them.
		 */
		async loadImages(): Promise<boolean> {
			if (!withImages() || loadingImages) return true;
			loadingImages = true;
			const { current, answer } = await request();
			if (!current) return true;
			loadingImages = false;
			if (answer === null) return false;
			if (typeof answer !== 'string') wantImages = true;
			take(answer);
			return true;
		},
		togglePlain(): void {
			if (!view?.document) return;
			plain = !plain;
			// The new iframe would find an expired view, or images no longer served.
			const stale = deps.now() - receivedAt >= VIEW_FRESH_MS;
			if (!plain && (stale || (wantImages && withImages()))) {
				viewStatus = 'none';
				delayed = false;
				schedule();
			}
		},
		/** A choice of read or unread, shown before the server confirms it. */
		setRead(read: boolean): void {
			if (facts) facts = { ...facts, is_read: read };
		},
		/** Locked or not, the same. */
		setLocked(locked: boolean): void {
			if (facts) facts = { ...facts, locked };
		},
		setMuted(muted: boolean): void {
			if (facts) facts = { ...facts, muted };
		},
		/** Moved here, before the server confirms it. */
		setPlace(place: Place): void {
			if (facts) facts = placedAt(facts, place);
		},
		/** Corrected here, the same. */
		correct(choice: Choice): void {
			if (!facts) return;
			facts = { ...facts, ...choice };
			if (choice.is_phishing) hideDocument();
		},
		get id() {
			return id;
		},
		get facts() {
			return facts;
		},
		/** `null` before the server answers. */
		get formatted() {
			return formatted;
		},
		get state(): 'closed' | 'loading' | 'ready' | 'missing' | 'failed' {
			if (id === null) return 'closed';
			if (facts) return 'ready';
			return missing ? 'missing' : failed ? 'failed' : 'loading';
		},
		/** What fills the space of the mail. */
		get body() {
			return body();
		},
		/** Why the text shows in place of a document, if it does. */
		get notice(): 'refused' | 'failed' | null {
			if (!facts) return null;
			if (!facts.formatted || viewStatus === 'refused') return 'refused';
			return viewStatus === 'failed' ? 'failed' : null;
		},
		/** Not in the mailbox, as the index or the mailbox says. */
		get gone() {
			return facts !== null && (facts.gone || viewStatus === 'missing');
		},
		/** Of the iframe. */
		get source(): string | null {
			if (body() !== 'document') return null;
			return (wantImages && withImages()) || view!.document!.url;
		},
		get view() {
			return view;
		},
		/**
		 * The files of the mail that its document shows as images; `null` while it is not known.
		 * They stay told while the plain text shows: the document is one touch away.
		 */
		get shownImages(): string[] | null {
			const without = ['refused', 'failed', 'missing'].includes(viewStatus);
			if (without || facts?.formatted === false) return [];
			return view?.shown_images ?? null;
		},
		get images(): 'none' | 'blocked' | 'shown' {
			if (body() !== 'document' || !withImages()) return 'none';
			return wantImages ? 'shown' : 'blocked';
		},
		get loadingImages() {
			return loadingImages;
		},
		get plain() {
			return plain;
		}
	};
}

export type Reader = ReturnType<typeof createReader>;

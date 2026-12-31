/** The other mails of the open one's conversation. Late answers are dropped. */
import type { components } from '../api/schema';

export type Conversation = components['schemas']['ConversationDto'];

export interface ConversationDeps {
	/** `null` (or a throw) means that it failed. */
	fetch(id: number): Promise<Conversation | 'missing' | null>;
}

export function createConversation(deps: ConversationDeps) {
	let mail = $state<number | null>(null);
	let known = $state.raw<Conversation | null>(null);
	let failed = $state(false);
	let retrying = $state(false);
	/** Counts the mails: an answer about an earlier one is dropped. */
	let opening = 0;
	let asked = 0;
	let applied = 0;

	async function ask(): Promise<void> {
		const from = opening;
		const mine = ++asked;
		const answer = await deps.fetch(mail!).catch(() => null);
		if (from !== opening) return;
		if (mine === asked) retrying = false;
		if (answer === null) {
			// What is on screen stays; an older request may still bring it.
			if (!known && mine === asked) failed = true;
			return;
		}
		if (mine < applied) return;
		applied = mine;
		failed = false;
		known = answer === 'missing' ? null : answer;
	}

	return {
		/** The open mail, once its facts are there; `null` before, and without one. */
		follow(id: number | null): void {
			if (id === mail) return;
			opening++;
			mail = id;
			known = null;
			failed = retrying = false;
			if (id !== null) void ask();
		},
		/** `mails_changed`. */
		reload(): void {
			if (mail !== null) void ask();
		},
		/** The failure stays until the answer. */
		async retry(): Promise<void> {
			if (!failed || retrying) return;
			retrying = true;
			await ask();
		},
		get mail() {
			return mail;
		},
		/** Oldest first. Empty when the mail is alone. */
		get mails(): Conversation['mails'] {
			return known && known.total > 1 ? known.mails : [];
		},
		/** Those that `mails` leaves out included; 0 when the mail is alone. */
		get total(): number {
			return known && known.total > 1 ? known.total : 0;
		},
		get failed() {
			return failed;
		},
		get retrying() {
			return retrying;
		}
	};
}

export type ConversationState = ReturnType<typeof createConversation>;

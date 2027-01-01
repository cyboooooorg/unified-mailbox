/** The files of the open mail: their list, and the download of one. Late answers are dropped. */
import { SvelteSet } from 'svelte/reactivity';
import type { components } from '../api/schema';

export type Attachment = components['schemas']['AttachmentDto'];
export type AttachmentList = components['schemas']['AttachmentListDto'];

export interface AttachmentsDeps {
	/** `too_large`: the mail cannot be read. `missing`: not in the mailbox any more. */
	fetchList(id: number): Promise<AttachmentList | 'too_large' | 'missing' | null>;
	/** The address of the file, or why not. `confirm`: only once the user accepted the warning. */
	prepare(
		id: number,
		attachment: string,
		confirmed: boolean
	): Promise<{ url: string } | { error: string } | 'confirm'>;
	/** Hands an address over to the browser, which saves the file. */
	save(url: string): void;
}

/** Going fast through the list reads no mailbox, as for the view. */
const DELAY_MS = 300;

export function createAttachments(deps: AttachmentsDeps) {
	let mail: number | null = null;
	/** As the server knows it; `null`: nothing to ask. */
	let formatted: boolean | null = null;
	let files = $state.raw<Attachment[]>([]);
	let complete = $state(true);
	let failure = $state<'too_large' | 'missing' | 'failed' | null>(null);
	let retrying = $state(false);
	/** Files of a mail the server found dangerous after it gave the list. */
	const dangerous = new SvelteSet<string>();
	const preparing = new SvelteSet<string>();
	/** Counts the lists asked for: an answer to an earlier one is dropped. */
	let asked = 0;
	/** Counts the mails: a file of an earlier one is not saved. */
	let opening = 0;
	/** Another mail was open: the list waits. */
	let delayed = false;
	let openedAt = 0;
	let timer: ReturnType<typeof setTimeout> | undefined;

	function clear(): void {
		asked++;
		opening++;
		clearTimeout(timer);
		files = [];
		complete = true;
		failure = null;
		retrying = false;
		dangerous.clear();
		preparing.clear();
	}

	async function ask(): Promise<void> {
		const mine = ++asked;
		const answer = await deps.fetchList(mail!).catch(() => null);
		if (mine !== asked) return;
		retrying = false;
		dangerous.clear();
		const list = typeof answer === 'string' ? null : answer;
		files = list?.files ?? [];
		complete = list?.complete ?? true;
		failure = typeof answer === 'string' ? answer : list ? null : 'failed';
	}

	return {
		/**
		 * The open mail, from the moment it is chosen, and whether it may show formatted once
		 * the server said so: `null` before, and when its mailbox lost it. A mail that turns
		 * dangerous has other warnings: its list is asked for again.
		 */
		follow(id: number | null, may: boolean | null): void {
			if (id !== mail) {
				clear();
				delayed = mail !== null;
				openedAt = Date.now();
				mail = id;
				formatted = null;
			}
			if (id === null || may === formatted) return;
			formatted = may;
			if (may === null) return clear();
			clearTimeout(timer);
			const wait = delayed ? openedAt + DELAY_MS - Date.now() : 0;
			if (wait > 0) timer = setTimeout(() => void ask(), wait);
			else void ask();
		},
		/** The failure stays until the answer. */
		async retry(): Promise<void> {
			if (failure !== 'failed' || retrying) return;
			retrying = true;
			await ask();
		},
		/**
		 * Asks for the address of a file, then lets the browser save it. Gives the reason of a
		 * failure, `confirm` when the user must accept a warning first, or `null`.
		 */
		async download(id: string, confirmed: boolean): Promise<{ error: string } | 'confirm' | null> {
			if (mail === null || preparing.has(id)) return null;
			const from = opening;
			const safe = formatted;
			preparing.add(id);
			const answer = await deps.prepare(mail, id, confirmed);
			if (from !== opening) return null;
			preparing.delete(id);
			// Found dangerous meanwhile: the server no longer gives a file accepted before.
			if (answer === 'confirm' || (safe && !formatted)) {
				dangerous.add(id);
				return 'confirm';
			}
			if ('error' in answer) return answer;
			deps.save(answer.url);
			return null;
		},
		get files(): Attachment[] {
			return files.map((file) =>
				dangerous.has(file.id) ? { ...file, warning: 'dangerous_mail' } : file
			);
		},
		/** `false` when the mail may have files that the list does not. */
		get complete() {
			return complete;
		},
		get failure() {
			return failure;
		},
		get retrying() {
			return retrying;
		},
		preparing: (id: string): boolean => preparing.has(id)
	};
}

export type Attachments = ReturnType<typeof createAttachments>;

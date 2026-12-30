/** The files of the open mail: their list, and the download of one. Late answers are dropped. */
import { SvelteMap, SvelteSet } from 'svelte/reactivity';
import type { components } from '../api/schema';

export type Attachment = components['schemas']['AttachmentDto'];

export interface AttachmentsDeps {
	/** `too_large`: the mail cannot be read. `missing`: not in the mailbox any more. */
	fetchList(id: number): Promise<Attachment[] | 'too_large' | 'missing' | null>;
	/** The address of the file, or why not. `confirm`: only once the user accepted the warning. */
	prepare(
		id: number,
		attachment: string,
		confirmed: boolean
	): Promise<{ url: string } | { error: string } | 'confirm'>;
	/** Hands an address over to the browser, which saves the file. */
	save(url: string): void;
}

/** What calls for a list: a mail that turns dangerous has other warnings. */
export interface Asked {
	id: number;
	formatted: boolean;
}

/** Going fast through the list reads no mailbox, as for the view. */
const DELAY_MS = 300;

export function createAttachments(deps: AttachmentsDeps) {
	let mail: Asked | null = null;
	let files = $state.raw<Attachment[]>([]);
	let failure = $state<'too_large' | 'missing' | 'failed' | null>(null);
	/** Warnings the server found after it gave the list. */
	const found = new SvelteMap<string, Attachment['warning']>();
	const preparing = new SvelteSet<string>();
	/** Counts the lists asked for: an answer to an earlier one is dropped. */
	let asked = 0;
	/** Counts the mails: a file of an earlier one is not saved. */
	let opening = 0;
	let timer: ReturnType<typeof setTimeout> | undefined;

	async function ask(): Promise<void> {
		const mine = ++asked;
		const answer = await deps.fetchList(mail!.id).catch(() => null);
		if (mine !== asked) return;
		found.clear();
		if (Array.isArray(answer)) {
			files = answer;
			failure = null;
		} else {
			files = [];
			failure = answer ?? 'failed';
		}
	}

	return {
		/** The mail on screen; `null` without one, or when its mailbox lost it. */
		follow(next: Asked | null): void {
			if (next?.id === mail?.id && next?.formatted === mail?.formatted) return;
			const other = next?.id !== mail?.id;
			const delayed = other && mail !== null;
			mail = next && { id: next.id, formatted: next.formatted };
			asked++;
			clearTimeout(timer);
			if (other) {
				opening++;
				files = [];
				failure = null;
				found.clear();
				preparing.clear();
			}
			if (!next) return;
			if (delayed) timer = setTimeout(() => void ask(), DELAY_MS);
			else void ask();
		},
		retry(): void {
			if (!mail || failure !== 'failed') return;
			failure = null;
			void ask();
		},
		/**
		 * Asks for the address of a file, then lets the browser save it. Gives the reason of a
		 * failure, `confirm` when the user must accept a warning first, or `null`.
		 */
		async download(
			file: Attachment,
			confirmed: boolean
		): Promise<{ error: string } | 'confirm' | null> {
			if (!mail || preparing.has(file.id)) return null;
			const from = opening;
			preparing.add(file.id);
			const answer = await deps.prepare(mail.id, file.id, confirmed);
			if (from !== opening) return null;
			preparing.delete(file.id);
			if (answer === 'confirm') {
				// Without a warning in the list: the mail turned dangerous since.
				if (!file.warning) found.set(file.id, 'dangerous_mail');
				return 'confirm';
			}
			if ('error' in answer) return answer;
			deps.save(answer.url);
			return null;
		},
		get files(): Attachment[] {
			return files.map((file) => ({ ...file, warning: found.get(file.id) ?? file.warning }));
		},
		get failure() {
			return failure;
		},
		preparing: (id: string): boolean => preparing.has(id)
	};
}

export type Attachments = ReturnType<typeof createAttachments>;

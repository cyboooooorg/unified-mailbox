/** Settling a mail from Home: it leaves the screen at once, and comes back when refused. */
import { SvelteMap } from 'svelte/reactivity';
import type { components } from '../api/schema';
import { m } from '#lib/paraglide/messages.js';
import { followUpOf, settledText, settleFailedText } from '../moves/follow-up';
import { messages } from '../ui';
import type { Part } from './load';

type Mail = components['schemas']['MailDto'];

/** `send` gives the mails that changed, `null` when the server refused. */
export function createSettling(
	send: (ids: number[], settled: boolean) => Promise<number[] | null>
) {
	/** When the server took each mail settled here; `null` while it has not answered. */
	const settled = new SvelteMap<number, number | null>();
	/** Ends with the last request: an opposite one could overtake it. */
	let turn: Promise<unknown> = Promise.resolve();
	function inTurn<T>(ask: () => Promise<T>): Promise<T> {
		const mine = turn.then(ask);
		turn = mine.catch(() => {});
		return mine;
	}

	/** Whether what was asked for at `at` may still show the mail. */
	const hides = (id: number, at: Date): boolean => {
		const taken = settled.get(id);
		return taken === null || (taken !== undefined && at.getTime() <= taken);
	};

	return {
		/** What is left of a part loaded at `at`. */
		left({ total, mails }: Part, at: Date): Part {
			const kept = mails.filter((mail) => !hides(mail.id, at));
			return { total: total - (mails.length - kept.length), mails: kept };
		},
		async settle(mail: Mail): Promise<void> {
			const { id } = mail;
			let undone = false;
			settled.set(id, null);
			const sent = inTurn(() => send([id], true)).catch(() => 'lost' as const);
			const undo = async () => {
				undone = true;
				settled.delete(id);
				const back = inTurn(async () => {
					const answer = await sent;
					// Lost, it may have applied. Refused, nothing has to be taken back.
					const ids = answer === 'lost' ? [id] : (answer ?? []);
					return ids.length === 0 ? [] : send(ids, false);
				});
				const done = (await back.catch(() => null)) !== null;
				messages.follow(done ? m.move_undone() : settleFailedText(1), { minor: done });
			};
			const text = settledText(1, followUpOf(mail) === 'waiting');
			const of = messages.show(text, { undo: () => void undo() });
			const answer = await sent;
			// The undo speaks for both.
			if (undone) return;
			if (answer === null || answer === 'lost') {
				settled.delete(id);
				messages.follow(settleFailedText(1), { of });
			} else settled.set(id, Date.now());
		}
	};
}

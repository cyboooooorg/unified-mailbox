/** How long a message stays, and so how long an action can be undone. */
export const MESSAGE_MS = 8000;

interface Message {
	id: number;
	text: string;
	undo?: () => void;
}

function createMessages() {
	let current = $state.raw<Message | null>(null);
	let shown = 0;
	/** What waits for the Undo on screen to end. */
	const waiting: Message[] = [];

	return {
		/** The message on screen, shown by `<Messages />`. */
		get current(): Message | null {
			return current;
		},
		/** To give `show` when an action waits for its answer to say what it did. */
		stamp: (): number => shown,
		/**
		 * Shows a message in place of the one on screen; `undo` adds the Undo button. That of
		 * an action `asked` before the one on screen waits, so that both can be undone.
		 */
		show(text: string, { undo, asked }: { undo?: () => void; asked?: number } = {}): number {
			const message = { id: ++shown, text, undo };
			if (asked !== undefined && current?.undo && current.id > asked) waiting.push(message);
			else current = message;
			return message.id;
		},
		/**
		 * Says how an action ended, in place of its own message `of`. The Undo of a later
		 * action stays: the text waits for its end, or is dropped when it is `minor`.
		 */
		follow(
			text: string,
			{ of, undo, minor = false }: { of?: number; undo?: () => void; minor?: boolean } = {}
		): void {
			const queued = waiting.findIndex((message) => message.id === of);
			if (queued >= 0) waiting[queued] = { id: waiting[queued].id, text, undo };
			else if (!current?.undo || current.id === of) current = { id: ++shown, text, undo };
			else if (!minor) waiting.push({ id: ++shown, text });
		},
		hide(): void {
			current = waiting.shift() ?? null;
		},
		/** Undoes what the message on screen says, as its button. */
		undo(): void {
			const action = current?.undo;
			current = null;
			action?.();
		}
	};
}

export const messages = createMessages();

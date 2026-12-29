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
	const waiting: string[] = [];

	return {
		/** The message on screen, shown by `<Messages />`. */
		get current(): Message | null {
			return current;
		},
		/** Shows a message in place of the one on screen; `undo` adds the Undo button. */
		show(text: string, options: { undo?: () => void } = {}): number {
			current = { id: ++shown, text, undo: options.undo };
			return shown;
		},
		/**
		 * Says how an action ended, in place of its own message `of`. The Undo of a later
		 * action stays: the text waits for its end, or is dropped when it is `minor`.
		 */
		follow(
			text: string,
			{ of, undo, minor = false }: { of?: number; undo?: () => void; minor?: boolean } = {}
		): void {
			if (!current?.undo || current.id === of) current = { id: ++shown, text, undo };
			else if (!minor) waiting.push(text);
		},
		hide(): void {
			const text = waiting.shift();
			current = text === undefined ? null : { id: ++shown, text };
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

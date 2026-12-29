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

	return {
		/** The message on screen, shown by `<Messages />`. */
		get current(): Message | null {
			return current;
		},
		/** Shows a message in place of the one on screen; `undo` adds the Undo button. */
		show(text: string, options: { undo?: () => void } = {}): void {
			current = { id: ++shown, text, undo: options.undo };
		},
		hide(): void {
			current = null;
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

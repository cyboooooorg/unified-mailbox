import type { TokenStore } from '../auth/token-store';
import { connectEvents, type EventStreamOptions, type StreamState } from './stream';

type Listener = Pick<EventStreamOptions, 'onConnect' | 'onEvent'>;

/** One event stream for the whole app, whichever screens listen to it. */
export function createEventHub(connect: typeof connectEvents = connectEvents) {
	// eslint-disable-next-line svelte/prefer-svelte-reactivity -- no template reads it
	const listeners = new Set<Listener>();
	let state = $state<StreamState>('connecting');

	/** One listener that throws must not keep the others from hearing. */
	const tell = (call: (listener: Listener) => void) => {
		for (const listener of [...listeners]) {
			try {
				call(listener);
			} catch (error) {
				console.error('events: a listener threw', error);
			}
		}
	};

	return {
		get state(): StreamState {
			return state;
		},
		/** Opens the stream; the layout does it once per session. Returns what closes it. */
		start(session: { tokens: TokenStore; onUnauthorized: () => void }): () => void {
			const controller = new AbortController();
			const { signal } = controller;
			state = 'connecting';
			void connect({
				...session,
				onConnect: () => tell((listener) => listener.onConnect()),
				onEvent: (event) => tell((listener) => listener.onEvent(event)),
				// A closed stream says "stopped" late, maybe after the next one opened.
				onState: (next) => {
					if (!signal.aborted) state = next;
				},
				signal
			});
			return () => controller.abort();
		},
		/** Returns what unsubscribes. A screen that opens later reads `state` itself. */
		subscribe(listener: Listener): () => void {
			listeners.add(listener);
			return () => listeners.delete(listener);
		}
	};
}

export type EventHub = ReturnType<typeof createEventHub>;

export const events = createEventHub();

import { api } from '../api/app';
import { describeError, genericError } from '../api/errors';
import type { components } from '../api/schema';
import { events } from '../events/hub.svelte';
import { createReloadSync } from '../status/sync';

export type Mode = components['schemas']['ModeDto'];

/** Whether the server only simulates or acts on the mailboxes, the same for every device. */
function createMode() {
	let current = $state<Mode | null>(null);
	let failed = $state(false);
	let running = false;

	const sync = createReloadSync<Mode>(
		async () => (await api.GET('/api/v1/settings/mode')).data?.mode ?? null,
		(state) => {
			if (!running) return;
			failed = state.failed;
			// A read that failed keeps the last known mode, which `choose` may have set.
			if (!state.failed) current = state.data;
		}
	);
	return {
		/** The last known one; `null` while not known. */
		get current(): Mode | null {
			return current;
		},
		/** Whether the last read failed. */
		get failed(): boolean {
			return failed;
		},
		/** Follows the server; the layout does it once per session. Returns what stops it. */
		start: (): (() => void) => {
			running = true;
			void sync.load();
			const leave = events.subscribe({
				onConnect: () => sync.changed(),
				onEvent: ({ type }) => {
					if (type === 'settings_changed') sync.changed();
				}
			});
			return () => {
				running = false;
				leave();
				current = null;
				failed = false;
			};
		},
		/** Stores the mode. The caller has the user's agreement to go active. Returns the error. */
		async choose(mode: Mode): Promise<string | null> {
			try {
				const { data, error } = await api.PUT('/api/v1/settings/mode', {
					body: mode === 'active' ? { mode, confirm: true } : { mode }
				});
				if (!data) return describeError(error);
				if (running) {
					current = data.mode;
					// Drops a read asked before the change, which may still say the old mode.
					void sync.load();
				}
				return null;
			} catch {
				return genericError();
			}
		}
	};
}

export const mode = createMode();

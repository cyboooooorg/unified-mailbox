import { api } from '../api/app';
import { events } from '../events/hub.svelte';
import { grouped } from '../status/grouped';
import { UNREAD } from '../home/numbers';
import { toQuery } from '../inbox/filters';
import { createReloadSync } from '../status/sync';

/** The unread mails of the inbox, for the title of the tab; `null` while not known. */
function createUnread() {
	let count = $state<number | null>(null);

	return {
		get count(): number | null {
			return count;
		},
		/** Follows the server; the layout does it once per session. Returns what stops it. */
		start(): () => void {
			let running = true;
			const sync = createReloadSync(
				async () => {
					const query = toQuery(UNREAD, new Date());
					return (await api.GET('/api/v1/mails/counts', { params: { query } })).data ?? null;
				},
				// A count that failed keeps the last one.
				({ data }) => {
					if (running) count = data?.total ?? null;
				}
			);
			const changes = grouped(() => sync.changed());
			void sync.load();
			const leave = events.subscribe({
				onConnect: changes.soon,
				onEvent: ({ type }) => {
					if (type === 'mails_changed' || type === 'accounts_changed') changes.soon();
				}
			});
			return () => {
				running = false;
				leave();
				changes.stop();
				count = null;
			};
		}
	};
}

export const unread = createUnread();

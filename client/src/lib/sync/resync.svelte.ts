import { api } from '../api/app';
import type { components } from '../api/schema';
import { createResync } from './resync';

const KEY = 'unified-mailbox.resync';

let job = $state.raw<components['schemas']['JobDto'] | null>(null);

/** The last full resync. It outlives the page. */
export const resync = {
	get job() {
		return job;
	},
	...createResync({
		async fetchJob(id) {
			try {
				const { data, response } = await api.GET('/api/v1/jobs/{id}', { params: { path: { id } } });
				return data ?? (response.status === 404 ? 'gone' : null);
			} catch {
				return null;
			}
		},
		onChange: (next) => (job = next),
		stored: {
			get() {
				try {
					return Number(localStorage.getItem(KEY)) || null;
				} catch {
					return null;
				}
			},
			set(id) {
				try {
					if (id === null) localStorage.removeItem(KEY);
					else localStorage.setItem(KEY, String(id));
				} catch {
					// Without storage, the result goes with the page.
				}
			}
		}
	})
};

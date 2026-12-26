import { m } from '#lib/paraglide/messages.js';
import { api } from '../api/app';
import { messages } from '../ui';
import { createRemovals, type Removal } from './removals';

let list = $state.raw<Removal[]>([]);

/** The removals under way. It outlives the page, which could not name them again. */
export const removals = {
	get list(): Removal[] {
		return list;
	},
	...createRemovals({
		async fetchJob(id) {
			try {
				const { data, response } = await api.GET('/api/v1/jobs/{id}', { params: { path: { id } } });
				return data ?? (response.status === 404 ? 'gone' : null);
			} catch {
				return null;
			}
		},
		onChange: (next) => (list = next),
		onRemoved: (email) => messages.show(m.accounts_removed({ email }))
	})
};

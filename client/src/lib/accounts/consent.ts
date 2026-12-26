import { api } from '../api/app';
import { describeError, genericError } from '../api/errors';
import type { components } from '../api/schema';
import { leave } from './leave';

/**
 * Sends the browser to the provider's consent page, for a new account or to
 * reconnect one. It comes back on `/accounts/oauth`. Returns the error, if any.
 */
export async function askConsent(
	target: { provider: components['schemas']['ProviderDto'] } | { id: number }
): Promise<string | null> {
	try {
		const { data, error } =
			'id' in target
				? await api.POST('/api/v1/accounts/{id}/reconnect', { params: { path: target } })
				: await api.POST('/api/v1/accounts/connect', { body: target });
		if (!data) return describeError(error);
		leave(data.authorize_url);
		return null;
	} catch {
		return genericError();
	}
}

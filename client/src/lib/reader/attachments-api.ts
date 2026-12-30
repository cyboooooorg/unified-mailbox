/** The files of a mail, from the server. */
import { api } from '../api/app';
import { API_BASE } from '../api/client';
import { describeError } from '../api/errors';
import type { AttachmentsDeps } from './attachments.svelte';

/** With `download`, a refusal is a failed download: the app stays on screen. */
export function save(url: string): void {
	const link = document.createElement('a');
	link.href = `${API_BASE}${url}`;
	link.download = '';
	document.body.append(link);
	link.click();
	link.remove();
}

export const attachmentsApi: AttachmentsDeps = {
	fetchList: async (id) => {
		const { data, response } = await api.GET('/api/v1/mails/{id}/attachments', {
			params: { path: { id } }
		});
		if (data) return data;
		if (response.status === 413) return 'too_large';
		return [404, 409].includes(response.status) ? 'missing' : null;
	},
	prepare: async (id, attachment, confirmed) => {
		const answer = await api
			.POST('/api/v1/mails/{id}/attachment-links', {
				params: { path: { id } },
				body: { attachment_id: attachment, confirmed }
			})
			.catch(() => null);
		if (answer?.data) return { url: answer.data.url };
		if (answer?.error?.error.code === 'confirmation_required') return 'confirm';
		return { error: describeError(answer?.error) };
	},
	save
};

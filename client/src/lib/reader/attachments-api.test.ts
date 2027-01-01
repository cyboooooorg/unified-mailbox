import { beforeEach, describe, expect, it, vi } from 'vitest';
import { errorMessage, genericError } from '../api/errors';

const { GET, POST } = vi.hoisted(() => ({ GET: vi.fn(), POST: vi.fn() }));
vi.mock('../api/app', () => ({ api: { GET, POST } }));

import { attachmentsApi } from './attachments-api';

const refusal = (status: number, code: string) => ({
	error: { error: { code, message: 'invented' } },
	response: new Response(null, { status })
});

beforeEach(() => {
	GET.mockReset();
	POST.mockReset();
});

describe('the list', () => {
	it('is what the server gives, empty too', async () => {
		const list = { files: [], complete: true };
		GET.mockResolvedValue({ data: list, response: new Response() });
		await expect(attachmentsApi.fetchList(7)).resolves.toEqual(list);
		expect(GET).toHaveBeenCalledWith('/api/v1/mails/{id}/attachments', {
			params: { path: { id: 7 } }
		});
	});

	it.each([
		[413, 'attachment_too_large', 'too_large'],
		[404, 'not_found', 'missing'],
		[409, 'mail_missing', 'missing'],
		[503, 'provider_unavailable', null]
	])('of a refusal %i %s is %s', async (status, code, expected) => {
		GET.mockResolvedValue(refusal(status, code));
		await expect(attachmentsApi.fetchList(7)).resolves.toBe(expected);
	});
});

describe('the address of a file', () => {
	const prepare = () => attachmentsApi.prepare(7, 'a/b', true);

	it('is asked for with the choice of the user', async () => {
		POST.mockResolvedValue({ data: { url: '/invented', expires_at: '2026-01-05T09:00:00Z' } });
		await expect(prepare()).resolves.toEqual({ url: '/invented' });
		expect(POST).toHaveBeenCalledWith('/api/v1/mails/{id}/attachment-links', {
			params: { path: { id: 7 } },
			body: { attachment_id: 'a/b', confirmed: true }
		});
	});

	it('may need a confirmation', async () => {
		POST.mockResolvedValue(refusal(409, 'confirmation_required'));
		await expect(prepare()).resolves.toBe('confirm');
	});

	it('refused comes with its reason', async () => {
		POST.mockResolvedValue(refusal(413, 'attachment_too_large'));
		await expect(prepare()).resolves.toEqual({ error: errorMessage('attachment_too_large') });
	});

	it('fails without the server too', async () => {
		POST.mockRejectedValue(new TypeError('offline'));
		await expect(prepare()).resolves.toEqual({ error: genericError() });
	});
});

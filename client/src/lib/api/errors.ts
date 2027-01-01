import { m } from '#lib/paraglide/messages.js';
import type { components } from './schema';

export type ErrorCode = components['schemas']['ErrorCode'];

/** A `Record` over every code: a new code without a message fails `npm run check`. */
const MESSAGES: Record<ErrorCode, () => string> = {
	invalid_pairing_code: () => m.error_invalid_pairing_code(),
	unauthorized: () => m.error_unauthorized(),
	not_found: () => m.error_not_found(),
	method_not_allowed: () => m.error_method_not_allowed(),
	payload_too_large: () => m.error_payload_too_large(),
	unsupported_media_type: () => m.error_unsupported_media_type(),
	invalid_request: () => m.error_invalid_request(),
	tag_name_taken: () => m.error_tag_name_taken(),
	tag_protected: () => m.error_tag_protected(),
	tag_in_use: () => m.error_tag_in_use(),
	trusted_sender_exists: () => m.error_trusted_sender_exists(),
	trusted_sender_from_config: () => m.error_trusted_sender_from_config(),
	provider_not_configured: () => m.error_provider_not_configured(),
	provider_uses_password: () => m.error_provider_uses_password(),
	login_refused: () => m.error_login_refused(),
	server_unsupported: () => m.error_server_unsupported(),
	provider_unavailable: () => m.error_provider_unavailable(),
	account_exists: () => m.error_account_exists(),
	account_removing: () => m.error_account_removing(),
	confirmation_required: () => m.error_confirmation_required(),
	formatted_view_refused: () => m.error_formatted_view_refused(),
	mail_missing: () => m.error_mail_missing(),
	move_already_undone: () => m.error_move_already_undone(),
	no_conversation: () => m.error_no_conversation(),
	mail_sent: () => m.error_mail_sent(),
	sender_not_verified: () => m.error_sender_not_verified(),
	unknown_tag: () => m.error_unknown_tag(),
	attachment_not_found: () => m.error_attachment_not_found(),
	attachment_too_large: () => m.error_attachment_too_large(),
	attachment_not_downloadable: () => m.error_attachment_not_downloadable(),
	internal: () => m.error_internal()
};

/** The message for any failure that has no known code, in the current language. */
export function genericError(): string {
	return m.error_generic();
}

export function errorMessage(code: ErrorCode): string {
	return MESSAGES[code]();
}

/** The message for a well-formed `{error: {code}}` body, else the generic one. */
export function describeError(body: unknown): string {
	if (typeof body === 'object' && body !== null && 'error' in body) {
		const error = body.error;
		if (typeof error === 'object' && error !== null && 'code' in error) {
			const code = error.code;
			if (typeof code === 'string' && Object.hasOwn(MESSAGES, code)) {
				return errorMessage(code as ErrorCode);
			}
		}
	}
	return genericError();
}

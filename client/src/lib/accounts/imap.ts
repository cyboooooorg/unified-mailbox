import type { components } from '../api/schema';

type Tls = components['schemas']['ImapTlsDto'];

/** The server stores both as `imap`: only the form tells them apart. */
export type MailboxKind = 'proton' | 'other';

/** What the form starts with. Proton Mail: the defaults of Bridge, on the server's machine. */
export const PRESETS: Record<MailboxKind, { host: string; port: string; tls: Tls }> = {
	proton: { host: '127.0.0.1', port: '1143', tls: 'starttls' },
	other: { host: '', port: '993', tls: 'tls' }
};

/** `null` unless it is a whole number from 1 to 65535. */
export function parsePort(text: string): number | null {
	if (!/^\d{1,5}$/.test(text.trim())) return null;
	const port = Number(text);
	return port >= 1 && port <= 65535 ? port : null;
}

/** Shorter pieces are easier to compare, and to break over lines. */
export function groupFingerprint(fingerprint: string): string[] {
	return fingerprint.match(/.{1,4}/g) ?? [];
}

/** Prints the fingerprint of the certificate a server shows, as the server writes it. */
export function certificateCommand(host: string, port: number, tls: Tls): string {
	const address = `${host.includes(':') ? `[${host}]` : host}:${port}`;
	const starttls = tls === 'starttls' ? '-starttls imap ' : '';
	return `openssl s_client ${starttls}-connect ${address} </dev/null 2>/dev/null | openssl x509 -outform DER | sha256sum`;
}

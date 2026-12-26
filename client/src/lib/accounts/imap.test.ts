import { describe, expect, it } from 'vitest';
import { certificateCommand, groupFingerprint, parsePort } from './imap';

describe('parsePort', () => {
	it.each([
		['993', 993],
		[' 1143 ', 1143],
		['1', 1],
		['65535', 65535]
	])('accepts "%s"', (text, port) => expect(parsePort(text)).toBe(port));

	it.each(['', '0', '65536', '-1', '99.3', '1e3', '0x10', 'imap'])('refuses "%s"', (text) =>
		expect(parsePort(text)).toBeNull()
	);
});

it('cuts a fingerprint in groups of four', () => {
	expect(groupFingerprint('0123456789ab')).toEqual(['0123', '4567', '89ab']);
});

// The commands of the README, "Connect Proton Mail or another IMAP mailbox".
describe('certificateCommand', () => {
	it('uses STARTTLS when the mailbox does', () => {
		expect(certificateCommand('127.0.0.1', 1143, 'starttls')).toBe(
			'openssl s_client -starttls imap -connect 127.0.0.1:1143 </dev/null 2>/dev/null | openssl x509 -outform DER | sha256sum'
		);
	});

	it('connects straight in TLS otherwise', () => {
		expect(certificateCommand('imap.example.com', 993, 'tls')).toMatch(
			/^openssl s_client -connect imap\.example\.com:993 </
		);
	});

	it('puts an IPv6 address in brackets', () => {
		expect(certificateCommand('::1', 1143, 'tls')).toContain('-connect [::1]:1143 ');
	});
});

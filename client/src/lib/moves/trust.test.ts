import { beforeEach, describe, expect, it, vi } from 'vitest';
import { locale } from '../i18n/locale.svelte';
import {
	mayTrust,
	patternName,
	trustedText,
	trustEffect,
	trustEndText,
	type TrustPreview
} from './trust';

vi.mock('../api/app', () => ({ api: {} }));

const preview = (over: Partial<TrustPreview> = {}): TrustPreview => ({
	pattern: 'shop.example',
	kind: 'domain',
	trusted: false,
	rescues_mail: true,
	others: 0,
	...over
});

beforeEach(() => locale.set('en'));

describe('whose sender may be trusted', () => {
	const mail = {
		sender: 'news@shop.example',
		sent: false,
		is_phishing: false,
		authenticated: true
	};
	it('takes a verified mail', () => expect(mayTrust(mail)).toBe(true));
	it.each([{ sender: null }, { sent: true }, { is_phishing: true }, { authenticated: false }])(
		'refuses %o',
		(over) => expect(mayTrust({ ...mail, ...over })).toBe(false)
	);
});

describe('who is trusted', () => {
	it('shows a domain with an @, and an address as it is', () => {
		expect(patternName(preview())).toBe('@shop.example');
		expect(patternName(preview({ pattern: 'ann@mail.example', kind: 'address' }))).toBe(
			'ann@mail.example'
		);
	});
});

describe('a hostile sender', () => {
	it('loses the characters that turn the text around', () =>
		expect(patternName(preview({ pattern: 'shop\u202e.example' }))).toBe('@shop.example'));
});

describe('what it will do', () => {
	const NEW = 'Its verified mails will no longer be taken for spam.';
	const DOMAIN = 'This covers every address of the domain.';
	it.each([
		[{}, `${NEW} ${DOMAIN} This mail will go back to the inbox.`],
		[{ kind: 'address' as const }, `${NEW} This mail will go back to the inbox.`],
		[{ others: 1 }, `${NEW} ${DOMAIN} This mail and 1 other will go from the junk to the inbox.`],
		[
			{ others: 1200 },
			`${NEW} ${DOMAIN} This mail and 1,200 others will go from the junk to the inbox.`
		],
		[{ rescues_mail: false }, `${NEW} ${DOMAIN}`],
		[
			{ rescues_mail: false, others: 1 },
			`${NEW} ${DOMAIN} 1 mail will go from the junk to the inbox.`
		],
		[
			{ rescues_mail: false, others: 2 },
			`${NEW} ${DOMAIN} 2 mails will go from the junk to the inbox.`
		],
		[{ trusted: true }, 'This sender is already accepted. This mail will go back to the inbox.']
	])('says it for %o', (over, text) => expect(trustEffect(preview(over))).toBe(text));
});

describe('what it did', () => {
	const DONE = '@shop.example is now always accepted.';
	it('names the sender, then the mails', () => {
		expect(trustedText(preview({ others: 2 }))).toBe(`${DONE} 3 mails moved to the inbox.`);
		expect(trustedText(preview({ rescues_mail: false }))).toBe(DONE);
		expect(trustedText(preview({ trusted: true }))).toBe('Mail moved to the inbox.');
	});
	it('adds only what went wrong, and keeps saying that the sender is accepted', () => {
		const asked = preview({ others: 2 });
		expect(trustEndText(asked, { failed: 0, unsure: false })).toBeNull();
		expect(trustEndText(asked, { failed: 1, unsure: false })).toBe(
			`${DONE} 2 mails moved to the inbox. 1 mail could not be moved.`
		);
		expect(trustEndText(asked, { failed: 0, unsure: true })).toBe(
			`${DONE} Some mails may not have been moved.`
		);
		const none = preview({ rescues_mail: false });
		expect(trustEndText(none, { failed: 0, unsure: true })).toBeNull();
		expect(trustEndText({ ...asked, trusted: true }, { failed: 3, unsure: false })).toBe(
			'3 mails could not be moved.'
		);
	});
});

/**
 * What the fake server answers about one mail: its facts, and its document as the
 * server builds it. Everything is invented.
 */
import { crc32, deflateSync } from 'node:zlib';
import type { components } from '../src/lib/api/schema';

type Schemas = components['schemas'];
type Mail = Schemas['MailDto'];

/** As `server/crates/http/src/mail_views.rs` sends them. */
export const PROTECTION = {
	'referrer-policy': 'no-referrer',
	'x-content-type-options': 'nosniff',
	'cache-control': 'no-store',
	'cross-origin-resource-policy': 'same-origin'
};
export const DOCUMENT_HEADERS = {
	'content-type': 'text/html; charset=utf-8',
	'content-security-policy':
		"default-src 'none'; img-src 'self'; style-src 'unsafe-inline'; " +
		"base-uri 'none'; form-action 'none'; frame-ancestors 'self'; sandbox allow-same-origin",
	...PROTECTION
};
export const IMAGE_HEADERS = {
	'content-type': 'image/png',
	'content-security-policy': "default-src 'none'; sandbox",
	...PROTECTION
};
const STYLE =
	'html{background:#fff;color-scheme:only light}' +
	'body{margin:0;padding:16px;color:#1f1f1f;font:16px/1.5 system-ui,-apple-system,' +
	'"Segoe UI",sans-serif;overflow-wrap:anywhere}' +
	'img{max-width:100%;height:auto}a[title]{cursor:help}';

interface Content {
	/** An image: `held` by the mail, or `remote`, without a source until asked. */
	html: (image: (n: number, where: 'held' | 'remote', alt: string) => string) => string;
	remote: number;
	trusted?: boolean;
	links: Schemas['MailLinkDto'][];
}

const link = (text: string, url: string) => `<a title="${url}">${text}</a>`;
const OFFERS = 'https://example.org/agence/visite?ref=lettre';
const WRITE = 'mailto:contact@example.org';

const paragraphs = (count: number) =>
	Array.from(
		{ length: count },
		(_, at) => `<p>Paragraphe ${at + 1} d’une longue lettre inventée pour ces essais.</p>`
	).join('');

const NEWSLETTER: Content = {
	remote: 1,
	links: [
		{ text: 'Confirmer la visite', url: OFFERS },
		{ text: 'Écrire à l’agence', url: WRITE }
	],
	html: (image) =>
		`<div style="max-width:560px;margin:auto">${image(0, 'held', 'Agence Lumière')}` +
		'<h2>Visite de mardi à 18 h</h2>' +
		'<p>Bonjour, merci de confirmer votre visite avant ce soir. Sans réponse, le créneau ' +
		'sera proposé à quelqu’un d’autre.</p>' +
		`${image(1, 'remote', 'Photo de l’appartement')}` +
		`<p>${link('Confirmer la visite', OFFERS)} · ${link('Écrire à l’agence', WRITE)}</p>` +
		// One the list of links does not hold, as a mail with more than 200.
		`<p>${link('Mentions', 'https://example.org/agence/mentions')}</p>` +
		'<p style="color:#666">À bientôt,<br>l’équipe</p></div>'
};

/** By the id of a mail of `inventedMails`; the others have a short document. */
const CONTENTS: Record<number, Content | null> = {
	1000: NEWSLETTER,
	999: { ...NEWSLETTER, trusted: true },
	// Wider than a phone, and as tall as whatever holds it.
	998: {
		remote: 0,
		links: [],
		html: () =>
			'<style>html,body{height:100%}</style>' +
			'<table width="1200" height="100%" style="background:#eef"><tr>' +
			'<td width="600">Colonne de gauche</td><td width="600">Colonne de droite</td>' +
			'</tr></table>'
	},
	// Dark rules of its own, as the server's cleaning leaves them.
	992: {
		remote: 1,
		links: [],
		html: (image) =>
			'<style>@media (no-color-scheme: dark){body,p{background:#000;color:#fff}}</style>' +
			`<p>Lettre inventée aux couleurs sombres.</p>${image(9, 'remote', 'Plan du quartier')}`
	},
	996: null,
	995: { remote: 0, links: [], html: () => paragraphs(80) },
	// What the sanitizer would remove: the policy and the sandbox must hold alone.
	994: {
		remote: 0,
		links: [],
		html: () =>
			'<script>parent.document.title = "pwned"</script>' +
			'<img src="/nowhere" onerror="parent.document.title = \'pwned\'" alt="">' +
			'<img src="https://outside.invalid/pixel.png" alt="outside">' +
			'<style>@import "https://outside.invalid/a.css";' +
			'body{background:url(https://outside.invalid/back.png)}</style>' +
			'<link rel="stylesheet" href="https://outside.invalid/b.css">' +
			'<form action="https://outside.invalid/send"><input name="secret" value="x">' +
			'<button>Send the form</button></form><p>Hostile and invented.</p>'
	}
};

const contentOf = (mail: Mail): Content | null =>
	mail.id in CONTENTS
		? CONTENTS[mail.id]
		: { remote: 0, links: [], html: () => `<p>${mail.subject}</p><p>${mail.preview}</p>` };

export function factsOf(
	mail: Mail,
	corrected: Schemas['MailDetailDto']['corrected'] = null
): Schemas['MailDetailDto'] {
	const { preview, ...rest } = mail;
	return {
		...rest,
		authenticated: !mail.is_phishing,
		reason: mail.sorted ? 'Une raison inventée par le classement.' : null,
		gone_since: mail.gone ? '2026-01-07T09:00:00Z' : null,
		text: mail.is_phishing
			? 'Votre colis est bloqué.\nRéglez 1,99 € ici : https://example.net/colis'
			: preview ||
				'Bonjour,\n\nMerci de confirmer votre visite de mardi à 18 h avant ce soir.\n' +
					'https://example.org/agence/visite?ref=lettre\n\nÀ bientôt,\nl’équipe',
		text_truncated: false,
		formatted: !mail.is_phishing && mail.tag !== 'spam',
		corrected
	};
}

export function viewOf(mail: Mail, token: string, until: number): Schemas['MailViewDto'] {
	const content = contentOf(mail);
	if (!content) {
		return {
			document: null,
			load_images: false,
			remote_images: 0,
			shown_images: [],
			links: [],
			truncated: false
		};
	}
	const url = `/api/v1/mail-views/document?t=${token}`;
	return {
		document: {
			url,
			url_with_images: content.remote > 0 ? `${url}&images=1` : null,
			expires_at: new Date(until).toISOString()
		},
		load_images: content.trusted ?? false,
		remote_images: content.remote,
		shown_images: [],
		links: content.links,
		truncated: false
	};
}

export function documentOf(mail: Mail, token: string, remote: boolean): string {
	const body = contentOf(mail)?.html((n, where, alt) => {
		const source =
			where === 'held' || remote ? ` src="/api/v1/mail-views/image?t=${token}&amp;n=${n}"` : '';
		const [width, height] = where === 'held' ? [120, 40] : [528, 220];
		return `<img alt="${alt}" width="${width}" height="${height}"${source}>`;
	});
	return (
		`<!doctype html><html><head><meta charset="utf-8"><style>${STYLE}</style>` +
		`</head><body>${body}</body></html>`
	);
}

/** A picture of one colour. */
export function png(width: number, height: number, rgb: [number, number, number]): Buffer {
	const chunk = (type: string, data: Buffer) => {
		const all = Buffer.concat([Buffer.from(type), data]);
		const out = Buffer.alloc(all.length + 8);
		out.writeUInt32BE(data.length, 0);
		all.copy(out, 4);
		out.writeUInt32BE(crc32(all), all.length + 4);
		return out;
	};
	const header = Buffer.alloc(13);
	header.writeUInt32BE(width, 0);
	header.writeUInt32BE(height, 4);
	header.set([8, 2, 0, 0, 0], 8);
	const line = Buffer.concat([Buffer.from([0]), Buffer.from(Array(width).fill(rgb).flat())]);
	return Buffer.concat([
		Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]),
		chunk('IHDR', header),
		chunk('IDAT', deflateSync(Buffer.concat(Array<Buffer>(height).fill(line)))),
		chunk('IEND', Buffer.alloc(0))
	]);
}

/** The files of the mails that have some. */
export const FILES: Record<number, (Schemas['AttachmentDto'] & { bytes: string })[]> = {
	999: [
		{
			id: '1',
			name: 'Programme complet du week-end à la montagne, version définitive relue par tous.pdf',
			size: 184_320,
			warning: null,
			download: 'yes',
			in_text: false,
			bytes: 'an invented document'
		},
		{
			id: '2',
			name: 'Budget_previsionnel_du_week-end_relu_par_tous.xlsm',
			size: 52_100,
			warning: 'risky_type',
			download: 'yes',
			in_text: false,
			bytes: 'an invented sheet'
		},
		{
			id: '3',
			name: 'film.mov',
			size: 61_000_000,
			warning: null,
			download: 'too_large',
			in_text: false,
			bytes: ''
		},
		{
			id: '4',
			name: 'Album',
			size: null,
			warning: null,
			download: 'cloud_link',
			in_text: false,
			bytes: ''
		}
	]
};

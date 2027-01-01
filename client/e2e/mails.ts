import type { components } from '../src/lib/api/schema';

type Schemas = components['schemas'];
type Mail = Schemas['MailDto'];

const MINUTE = 60_000;
const DAY = 24 * 60 * MINUTE;

/** Every mail here is invented, as the addresses (domains reserved for examples). */
const SAMPLES: Partial<Mail>[] = [
	{
		sender_name: 'Agence Lumière',
		subject: 'Visite de mardi : confirmez avant ce soir',
		tag: 'important',
		locked: true,
		is_read: false,
		summary:
			"L'agence demande de confirmer la visite de mardi à 18 h avant ce soir, sinon le créneau sera proposé à quelqu'un d'autre."
	},
	{
		sender_name: 'Zoé Martin',
		subject: 'Photos du week-end',
		tag: 'personal',
		is_read: false,
		summary: 'Zoé envoie les photos et demande si dimanche prochain convient pour le repas.'
	},
	{
		sender_name: 'Librairie du Canal',
		subject: 'Votre commande est prête à être retirée au magasin de la rue des Tanneurs',
		tag: 'transaction',
		is_read: false,
		summary: 'La commande peut être retirée jusqu’au 3 janvier.'
	},
	{
		sender_name: 'Service Colis',
		sender: 'colis@example.net',
		subject: 'Votre colis est bloqué, réglez 1,99 €',
		tag: 'spam',
		is_phishing: true,
		is_read: false,
		summary: 'Se fait passer pour un transporteur et demande un paiement.'
	},
	{
		sender_name: 'Nadia Benali',
		subject: 'Compte rendu de la réunion',
		tag: 'work',
		summary: 'Trois décisions, et une question sur le calendrier de janvier.'
	},
	{
		sender_name: null,
		sender: 'no-reply@example.org',
		subject: 'Nouvelle connexion à votre compte',
		tag: 'notification',
		summary: 'Connexion depuis un nouvel appareil.'
	},
	{
		sender_name: 'Paul Roussel',
		subject: '',
		tag: null,
		sorted: false,
		is_read: false,
		summary: null,
		preview: 'Salut, je te laisse les clés chez la voisine, elle est là jusqu’à 19 h.'
	},
	{
		sender_name: 'Club de lecture',
		subject: 'La lettre de décembre',
		tag: 'newsletter',
		gone: true,
		summary: 'Le programme de l’hiver et le livre du mois.'
	}
];

/** Out of the inbox, and recent: only a number that asks for their place counts them. */
const ELSEWHERE: Partial<Mail>[] = [
	{ id: 500, location: 'junk', tag: 'spam', sender_name: 'Loterie', subject: 'Vous avez gagné' },
	{ id: 499, location: 'trash', tag: 'work', sender_name: 'Nadia Benali', subject: 'Brouillon' }
];

/** 60 mails of the inbox, newest first, for `now`, then those out of it. */
export function inventedMails(now: number): Mail[] {
	const inbox: Mail[] = Array.from({ length: 60 }, (_, at) => ({
		id: 1000 - at,
		account_id: at % 3 === 2 ? 2 : 1,
		received_at: new Date(now - (at < 3 ? at * 37 * MINUTE : at * 0.4 * DAY)).toISOString(),
		sender: 'sender@example.com',
		sender_name: null,
		recipients: ['ann@example.com'],
		subject: '',
		location: 'inbox',
		folder_path: null,
		sent: false,
		tag: null,
		sorted: true,
		is_phishing: false,
		is_read: true,
		locked: false,
		muted: false,
		gone: false,
		spam_confirmed: false,
		left_out: false,
		to_reply: false,
		waiting: false,
		summary: null,
		preview: '',
		...SAMPLES[at % SAMPLES.length]
	}));
	const received_at = new Date(now - 2 * MINUTE).toISOString();
	const base = { ...inbox[1], received_at, summary: null };
	return [...inbox, ...ELSEWHERE.map((mail) => ({ ...base, ...mail }))];
}

/** The same mails, and three of one shop in the junk, of which one looks like phishing. */
export function junkMails(mails: Mail[]): Mail[] {
	const one = (id: number, sender: string, subject: string, over: Partial<Mail> = {}): Mail => ({
		...mails[0],
		id,
		sender,
		sender_name: 'Librairie des Tilleuls',
		subject,
		summary: null,
		preview: 'Une commande inventée.',
		locked: false,
		location: 'junk',
		tag: 'newsletter',
		...over
	});
	return [
		...mails,
		one(490, 'commandes@librairie-des-tilleuls.example', 'Votre commande est prête'),
		one(489, 'lettre@librairie-des-tilleuls.example', 'Les livres de janvier'),
		one(488, 'securite@librairie-des-tilleuls.example', 'Votre compte est bloqué', {
			is_phishing: true
		})
	];
}

/** The same mails, seven of them to reply, and two sent that wait for a reply. */
export function followedMails(mails: Mail[]): Mail[] {
	const asks = new Set(
		mails
			.filter((mail) => ['personal', 'work'].includes(mail.tag ?? ''))
			.slice(0, 7)
			.map(({ id }) => id)
	);
	const sent = (id: number, recipients: string[], subject: string, days: number): Mail => ({
		...mails[0],
		id,
		received_at: new Date(new Date(mails[0].received_at).getTime() - days * DAY).toISOString(),
		sender: 'ann@example.com',
		sender_name: 'Ann',
		recipients,
		subject,
		summary: null,
		location: 'sent',
		sent: true,
		sorted: false,
		tag: null,
		is_read: true,
		locked: false,
		waiting: true
	});
	return [
		...mails.map((mail) => (asks.has(mail.id) ? { ...mail, to_reply: true } : mail)),
		sent(450, ['syndic@example.org'], 'Devis pour la toiture : relance', 4),
		sent(449, ['bob@example.net', 'cleo@example.org'], 'Date du prochain atelier', 9)
	];
}

/** The mails of one conversation, oldest first; the last is the second one of the inbox. */
export const THREAD = [440, 441, 442, 999];

/** The mails, with those that make a conversation with the second one of the inbox. */
export function threadMails(mails: Mail[]): Mail[] {
	const last = mails.find((mail) => mail.id === THREAD[3])!;
	const at = (days: number) =>
		new Date(new Date(last.received_at).getTime() - days * DAY).toISOString();
	const before: Partial<Mail>[] = [
		{ location: 'archive', summary: 'Propose un week-end à la montagne.' },
		{
			location: 'sent',
			sent: true,
			sorted: false,
			tag: null,
			sender: 'ann@example.com',
			sender_name: 'Ann',
			recipients: ['sender@example.com'],
			summary: null,
			preview: 'Avec plaisir ! Je prends l’appareil photo, tu t’occupes du gîte ?'
		},
		{ location: 'folder', folder_path: 'Famille/Vacances', summary: 'Le gîte est réservé.' }
	];
	return [
		...mails,
		...before.map((over, index) => ({
			...last,
			is_read: true,
			id: THREAD[index],
			received_at: at(9 - 2 * index),
			...over
		}))
	];
}

/** The same conversation, with an unread mail more in the inbox. */
export function groupedMails(mails: Mail[]): Mail[] {
	const last = THREAD[2];
	return threadMails(mails)
		.map((mail) =>
			mail.id === last
				? { ...mail, location: 'inbox' as const, folder_path: null, is_read: false }
				: mail
		)
		.sort((a, b) => Date.parse(b.received_at) - Date.parse(a.received_at) || b.id - a.id);
}

export function conversationOf(mails: Mail[], id: number): Schemas['ConversationDto'] | undefined {
	const one = mails.find((mail) => mail.id === id);
	if (!one) return undefined;
	const thread = THREAD.flatMap((of) => mails.find((mail) => mail.id === of) ?? []);
	const found = thread.includes(one) ? thread : [one];
	return { mails: found, total: found.length };
}

export const tags: Schemas['TagDto'][] = (
	[
		['important', '#d64545'],
		['personal', '#7a5cc9'],
		['work', '#2f6fd0'],
		['transaction', '#2c8a5b'],
		['notification', '#8a8a94'],
		['newsletter', '#c98a1b'],
		['promotion', '#c2559d'],
		['spam', '#5b5b63']
	] as const
).map(([key, color]) => ({
	key,
	name: null,
	description: null,
	color,
	is_default: true,
	deletable: key !== 'spam',
	mail_count: 0
}));

export const folders: Schemas['MailFoldersDto'] = {
	folders: [
		{ account_id: 1, path: 'Maison/Travaux' },
		{ account_id: 1, path: 'Maison/Énergie' },
		{ account_id: 2, path: 'Clients/Acme' }
	]
};

const fold = (text: string) => text.normalize('NFD').replace(/\p{M}/gu, '').toLowerCase();

/** Whether each word of `asked` starts one of `texts`, as the index of the server does. */
function hasWords(asked: string, texts: (string | null | undefined)[]): boolean {
	const words = fold(texts.join(' ')).split(/[^\p{L}\p{N}]+/u);
	return fold(asked)
		.split(/[^\p{L}\p{N}]+/u)
		.every((word) => words.some((one) => one.startsWith(word)));
}

/** The filters of `GET /mails` the tests need: not the folders. */
function matching(mails: Mail[], query: URLSearchParams): Mail[] {
	const tag = query.getAll('tag');
	const places = query.getAll('location');
	const accounts = query.getAll('account_id');
	const sender = query.get('sender');
	const from = query.getAll('from');
	const text = query.getAll('text');
	const asks = (name: string) => query.get(name) === 'true';
	const since = query.get('since');
	const until = query.get('until');
	return mails.filter(
		(mail) =>
			(places.length === 0
				? !(asks('waiting') ? ['trash'] : ['junk', 'sent', 'trash']).includes(mail.location)
				: places.includes(mail.location)) &&
			(accounts.length === 0 || accounts.includes(String(mail.account_id))) &&
			((sender === null && from.length === 0) ||
				mail.sender === sender ||
				from.some((one) => hasWords(one, [mail.sender, mail.sender_name]))) &&
			text.every((one) =>
				hasWords(one, [mail.subject, mail.sender, mail.sender_name, mail.summary, mail.preview])
			) &&
			(query.get('left_out') === null || String(mail.left_out) === query.get('left_out')) &&
			(!asks('hide_spam') || (mail.tag !== 'spam' && !mail.is_phishing)) &&
			(!asks('to_reply') || mail.to_reply) &&
			(!asks('waiting') || mail.waiting) &&
			(!asks('unread') || mail.is_read === false) &&
			(!asks('locked') || mail.locked) &&
			(!asks('muted') || mail.muted) &&
			(!asks('phishing') || mail.is_phishing) &&
			(!asks('tagged') || mail.tag !== null) &&
			(!asks('sort_failed') || (!mail.sorted && !mail.sent)) &&
			((tag.length === 0 && !asks('untagged')) ||
				(mail.tag === null ? asks('untagged') : tag.includes(mail.tag))) &&
			(since === null || new Date(mail.received_at) >= new Date(since)) &&
			(until === null || new Date(mail.received_at) < new Date(until))
	);
}

/** `GET /mails`: 50 by page, as the server, or `limit`. */
export function mailPage(mails: Mail[], query: URLSearchParams): Schemas['MailPageDto'] {
	const kept = matching(mails, query);
	const before = query.get('before');
	const start = before === null ? 0 : kept.findIndex((mail) => String(mail.id) === before) + 1;
	const items = kept.slice(start, start + Number(query.get('limit') ?? 50));
	const more = start + items.length < kept.length;
	return { items, total: kept.length, next_before: more ? String(items.at(-1)!.id) : null };
}

/** `GET /conversations`: the mails of `thread` are one, and each other mail its own. */
export function conversationPage(
	mails: Mail[],
	query: URLSearchParams,
	thread: number[] = THREAD
): Schemas['ConversationPageDto'] {
	const known = new Set(thread);
	const kept = matching(mails, query);
	const first = kept.find((mail) => known.has(mail.id));
	const heads = kept.filter((mail) => mail === first || !known.has(mail.id));
	const before = query.get('before');
	const start = before === null ? 0 : heads.findIndex((mail) => String(mail.id) === before) + 1;
	const page = heads.slice(start, start + Number(query.get('limit') ?? 50));
	const items = page.map((head) => {
		const of = (one: Mail) => (head === first ? known.has(one.id) : one === head);
		const all = mails.filter((mail) => of(mail) && (mail.location !== 'trash' || mail === head));
		const names = all.filter((mail) => !mail.sent).map((mail) => mail.sender_name || mail.sender);
		return {
			id: head === first ? Math.min(...thread) : head.id,
			mails: kept.filter(of),
			count: all.length,
			participants: [...new Set(names.reverse())].filter((name) => name !== null).slice(-3),
			user_wrote: all.some((mail) => mail.sent)
		};
	});
	const more = start + items.length < heads.length;
	return { items, total: heads.length, next_before: more ? String(page.at(-1)!.id) : null };
}

/** `GET /mails/counts`: how many, and by tag, most mails first. */
export function mailCounts(mails: Mail[], query: URLSearchParams): Schemas['MailCountsDto'] {
	const kept = matching(mails, query);
	const byTag = new Map<string | null, number>();
	for (const { tag } of kept) byTag.set(tag ?? null, (byTag.get(tag ?? null) ?? 0) + 1);
	const counted = [...byTag].map(([tag, count]) => ({ tag, count }));
	return {
		total: kept.length,
		tags: counted.sort((a, b) => b.count - a.count || ((a.tag ?? '') < (b.tag ?? '') ? -1 : 1))
	};
}

/** `GET /mails/senders`: most mails first, then by address. */
export function mailSenders(mails: Mail[], query: URLSearchParams): Schemas['MailSendersDto'] {
	const bySender = new Map<string, Schemas['SenderCountDto']>();
	// Newest first: the first name met is the one of the newest mail.
	for (const { sender, sender_name } of matching(mails, query)) {
		if (!sender) continue;
		const known = bySender.get(sender);
		if (known) known.count++;
		else bySender.set(sender, { address: sender, name: sender_name ?? null, count: 1 });
	}
	const senders = [...bySender.values()].sort(
		(a, b) => b.count - a.count || (a.address < b.address ? -1 : 1)
	);
	return { senders: senders.slice(0, Number(query.get('limit') ?? 50)) };
}

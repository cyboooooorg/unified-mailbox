import { createReadStream, existsSync, statSync } from 'node:fs';
import { createServer, type IncomingMessage, type ServerResponse } from 'node:http';
import type { AddressInfo } from 'node:net';
import { text } from 'node:stream/consumers';
import { extname, join, normalize } from 'node:path';
import type { components } from '../src/lib/api/schema';
import { auditPage } from './audit';
import {
	DOCUMENT_HEADERS,
	documentOf,
	factsOf,
	FILES,
	IMAGE_HEADERS,
	png,
	viewOf
} from './contents';
import { fakeDevices } from './device-store';
import {
	conversationOf,
	conversationPage,
	folders,
	followedMails,
	groupedMails,
	inventedMails,
	junkMails,
	mailCounts,
	mailPage,
	mailSenders,
	threadMails
} from './mails';
import { fakeSync } from './sync-store';
import { fakeTags } from './tag-store';

type Schemas = components['schemas'];

const TYPES: Record<string, string> = {
	'.css': 'text/css',
	'.html': 'text/html; charset=utf-8',
	'.js': 'text/javascript',
	'.svg': 'image/svg+xml',
	'.woff2': 'font/woff2'
};

/** The one the fake mail server shows. */
export const FINGERPRINT = '0123456789abcdef'.repeat(4);

const health: Schemas['HealthDto'] = { status: 'ok', version: '0.0.0-test' };
const account = (
	id: number,
	provider: Schemas['ProviderDto'],
	email: string,
	over: Partial<Schemas['AccountDto']> = {}
): Schemas['AccountDto'] => ({
	id,
	provider,
	email,
	status: 'connected',
	last_error: null,
	history_enabled: false,
	created_at: '2026-01-05T09:00:00Z',
	last_sync_at: new Date(Date.now() - 4 * 60_000).toISOString(),
	prune: null,
	history: {
		running: false,
		job_id: null,
		indexed: 0,
		last_run_at: null,
		done_at: null,
		next_run_at: null,
		error: null
	},
	...over
});
/** One in each state. */
const accounts: Schemas['AccountsDto'] = {
	accounts: [
		account(1, 'gmail', 'ann@example.com'),
		account(2, 'outlook', 'ann.with.a.rather.long.name@example.org', {
			status: 'needs_reconnect',
			last_error: 'outlook_invalid_grant'
		}),
		account(3, 'imap', 'ann@example.net', { last_error: 'provider_unavailable' })
	],
	connectable: ['gmail', 'imap', 'outlook']
};
const removal: Schemas['JobDto'] = {
	id: 12,
	kind: 'account_removal',
	status: 'running',
	done: 1200,
	failed: 0,
	total: 5400,
	error: null,
	created_at: '2026-01-05T09:00:00Z',
	finished_at: null
};
const classifier: Schemas['ClassifierStatusDto'] = {
	engine: 'claude_code',
	model: 'claude-haiku-5-5',
	budget_nanodollars: null,
	month: '2026-01',
	paused_until: null,
	reached: false,
	spent_nanodollars: 0,
	warned: false,
	usage: {
		observed_at: new Date(Date.now() - 4 * 60_000).toISOString(),
		windows: [
			{
				window: 'five_hour',
				utilization: 0.13,
				resets_at: new Date(Date.now() + 2 * 3_600_000).toISOString()
			},
			{
				window: 'seven_day',
				utilization: 0.71,
				resets_at: new Date(Date.now() + 3 * 86_400_000).toISOString()
			}
		]
	}
};
const language: Schemas['LanguageSettingDto'] = { language: null };

/** The certificate is unknown until the request accepts it; the password is then wrong. */
function connectImap(request: Schemas['ConnectImapRequest']): [number, unknown] {
	if (request.certificate === FINGERPRINT) {
		return [422, { error: { code: 'login_refused', message: 'login refused' } }];
	}
	return [200, { status: 'certificate_unknown', fingerprint: FINGERPRINT }];
}

/** Invented answers, by method and path: a body, or what gives a status and a body. */
const API: Record<string, unknown> = {
	'POST /api/v1/accounts/imap': connectImap,
	'DELETE /api/v1/accounts/1': (): [number, unknown] => [202, { job_id: removal.id }],
	'GET /api/v1/jobs/12': removal,
	'GET /api/v1/classifier/status': classifier,
	'GET /api/v1/folders': folders,
	'GET /api/v1/health': health,
	'GET /api/v1/settings/language': language,
	'PUT /api/v1/settings/language': language
};

function json(response: ServerResponse, status: number, body: unknown): void {
	response.writeHead(status, { 'content-type': 'application/json' }).end(JSON.stringify(body));
}

/** A page that closes cuts its requests: there is nobody left to answer. */
function withBody(request: IncomingMessage, answer: (body: string) => void): void {
	text(request).then(answer, (error: NodeJS.ErrnoException) => {
		if (error.code !== 'ECONNRESET') throw error;
	});
}

/** One of a mail of the index, one that Claude is still reading. */
const inventedCodes = (mail: number): Schemas['CodeDto'][] => {
	const code = (code: string, sender_name: string, sender: string, minutes: number) => ({
		code,
		sender_name,
		sender,
		account_id: 1,
		received_at: new Date(Date.now() - minutes * 60_000).toISOString(),
		expires_at: new Date(Date.now() + (15 - minutes) * 60_000).toISOString()
	});
	return [
		{ ...code('481516', 'Impôts en ligne', 'ne-pas-repondre@impots.example', 0), mail_id: null },
		{ ...code('7KQ2MX', 'Example Shop', 'no-reply@accounts.shop.example', 4), mail_id: mail }
	];
};

/** Serves a built directory as the Rust server does, with a fake API. */
export async function serve(
	directory: string,
	/**
	 * `followed`: some mails are to reply, and two wait for a reply. `thread`: one has a
	 * conversation, of which two are in the inbox when `'inbox'`. `mode`: active by default.
	 * `codes`: two one-time codes have just been received. `suspended`: mails gone from the
	 * first account wait for a confirmation. `junk`: a shop the user knows is in the junk.
	 */
	options: {
		csp?: string;
		followed?: boolean;
		thread?: boolean | 'inbox';
		mode?: Schemas['ModeDto'];
		codes?: boolean;
		suspended?: boolean;
		junk?: boolean;
	} = {}
): Promise<{
	url: string;
	refused(token: string): boolean;
	fail(now: boolean): void;
	arrive(subject: string): void;
	publish(event: Schemas['EventDto']): void;
	sync: Pick<ReturnType<typeof fakeSync>, 'step' | 'end' | 'read' | 'imported'>;
	close(): Promise<void>;
}> {
	if (!existsSync(join(directory, 'index.html'))) {
		throw new Error(`${directory} has no index.html: build it first`);
	}
	const streams = new Set<ServerResponse>();
	const publish = (event: Schemas['EventDto']) => {
		for (const stream of streams) stream.write(`data: ${JSON.stringify(event)}\n\n`);
	};
	// Each server has its own mails: the tests mark them.
	let mails = inventedMails(Date.now());
	const followed = options.followed ? followedMails(mails) : null;
	if (followed) mails = followed;
	if (options.thread === 'inbox') mails = groupedMails(mails);
	else if (options.thread) mails = threadMails(mails);
	if (options.junk) mails = junkMails(mails);
	let mode = options.mode ?? 'active';
	let failing = false;
	const mark = (ids: number[], read: boolean) => {
		mails = mails.map((mail) => (ids.includes(mail.id) ? { ...mail, is_read: read } : mail));
	};
	const lock = (ids: number[], locked: boolean) => {
		mails = mails.map((mail) => (ids.includes(mail.id) ? { ...mail, locked } : mail));
	};
	const markJob: Schemas['JobDto'] = {
		...removal,
		id: 20,
		kind: 'mails_read',
		status: 'succeeded',
		finished_at: '2026-01-05T09:00:01Z'
	};
	const labels = fakeTags(
		() => mails,
		(from, to) => {
			mails = mails.map((mail) => (mail.tag === from ? { ...mail, tag: to } : mail));
		},
		publish
	);
	const paired = fakeDevices(publish);
	const sync = fakeSync(accounts, 3, options.suspended ?? false, publish);
	/** The mails before each move, by the id of its job. */
	const moved = new Map<number, typeof mails>();
	const move = (ids: number[], to: Schemas['MoveTargetDto']): [number, unknown] => {
		const job_id = 100 + moved.size;
		moved.set(job_id, mails);
		mails = mails.map((mail) => (ids.includes(mail.id) ? { ...mail, location: to } : mail));
		return [202, { job_id }];
	};
	/** One conversation: the mails of the same name and subject. */
	const mute = (id: number, muted: boolean): Schemas['MailMuteDto'] => {
		const one = byId(id)!;
		const conversation = mails.filter(
			({ sender_name, subject }) => sender_name === one.sender_name && subject === one.subject
		);
		const archiving = conversation
			.filter((mail) => muted && mail.location === 'inbox' && !mail.locked && !mail.gone)
			.map((mail) => mail.id);
		mails = mails.map((mail) => (conversation.includes(mail) ? { ...mail, muted } : mail));
		if (archiving.length === 0) return { job_id: null, archiving };
		const job_id = 100 + moved.size;
		move(archiving, 'archive');
		return { job_id, archiving };
	};
	/** The first tag of each mail corrected here. */
	const firsts = new Map<number, string | null>();
	const factsNow = (mail: (typeof mails)[number]) => {
		const from = firsts.get(mail.id);
		return factsOf(mail, from === undefined ? null : { from, by_claude: true });
	};
	const correct = (id: number, over: Schemas['CorrectTagRequest']): Schemas['TagCorrectedDto'] => {
		const { tag: before, is_phishing } = byId(id)!;
		const tag = over.tag ?? null;
		if (!firsts.has(id)) firsts.set(id, before);
		if (firsts.get(id) === tag) firsts.delete(id);
		const flag = over.is_phishing ?? (tag === 'spam' && is_phishing);
		mails = mails.map((mail) =>
			mail.id === id ? { ...mail, tag, sorted: tag !== null, is_phishing: flag } : mail
		);
		return { before: { tag: before, is_phishing } };
	};
	/** The domains trusted here, and the one that each job began to trust. */
	const trusted = new Set<string>();
	const began = new Map<number, string>();
	const domainOf = (mail: (typeof mails)[number]) => mail.sender?.split('@')[1] ?? '';
	const trust = (id: number, act: boolean): [number, unknown] => {
		const mail = byId(id)!;
		if (mail.sent || mail.is_phishing) {
			const code = mail.sent ? 'mail_sent' : 'sender_not_verified';
			return [409, { error: { code, message: 'invented' } }];
		}
		const pattern = domainOf(mail);
		const others = mails.filter(
			(one) =>
				one.id !== id &&
				one.location === 'junk' &&
				domainOf(one) === pattern &&
				!one.is_phishing &&
				!one.spam_confirmed &&
				!one.locked
		);
		const rescues_mail = mail.location === 'junk';
		const known = trusted.has(pattern);
		if (!act) {
			return [
				200,
				{
					pattern,
					kind: 'domain',
					trusted: known,
					rescues_mail,
					others: others.length
				} satisfies Schemas['TrustSenderDto']
			];
		}
		const job = 100 + moved.size;
		if (!known) began.set(job, pattern);
		trusted.add(pattern);
		const answer = move([...(rescues_mail ? [id] : []), ...others.map((one) => one.id)], 'inbox');
		publish({ type: 'mails_changed' });
		return answer;
	};
	const archivable = (sender: string | null) =>
		mails.filter((mail) => mail.sender === sender && mail.location === 'inbox' && !mail.locked);
	/** The mail of each view, by its token; and the view of each mail, with its end. */
	const views = new Map<string, number>();
	const given = new Map<number, { token: string; until: number }>();
	const byId = (id: number) => mails.find((one) => one.id === id);
	const refused = new Set<string>();
	const pictures = [png(120, 40, [59, 76, 200]), png(528, 220, [190, 205, 225])];
	const inbox: Record<string, (body: unknown, query: URLSearchParams) => [number, unknown]> = {
		'GET /api/v1/settings/mode': () => [200, { mode } satisfies Schemas['ModeSettingDto']],
		'PUT /api/v1/settings/mode': (body) => {
			const next = body as Schemas['ModeUpdateDto'];
			if (next.mode === 'active' && !next.confirm) {
				return [409, { error: { code: 'confirmation_required', message: 'invented' } }];
			}
			mode = next.mode;
			publish({ type: 'settings_changed' });
			return [200, { mode } satisfies Schemas['ModeSettingDto']];
		},
		'GET /api/v1/accounts': () => sync.accounts(),
		'PUT /api/v1/accounts/1/history': (body) => sync.history(body as Schemas['HistoryRequest']),
		'GET /api/v1/sync': () => sync.status(),
		'PUT /api/v1/sync/paused': (body) => sync.pause(body as Schemas['SyncPausedDto']),
		'POST /api/v1/sync/resync': (body) => sync.resync(body as Schemas['ResyncRequest']),
		'GET /api/v1/jobs': () => sync.jobs(),
		'GET /api/v1/codes': () => [
			200,
			{ items: options.codes ? inventedCodes(mails[0].id) : [] } satisfies Schemas['CodesDto']
		],
		'GET /api/v1/audit': (_, query) => [200, auditPage(query)],
		'GET /api/v1/devices': () => paired.list(),
		'POST /api/v1/devices/pairing-codes': () => paired.code(),
		'POST /api/v1/pairing': (body) => paired.pair(body as Schemas['PairingRequest']),
		'GET /api/v1/tags': () => labels.list(),
		'POST /api/v1/tags': (body) => labels.create(body as Schemas['TagCreateDto']),
		'GET /api/v1/mails': (_, query) => [200, mailPage(mails, query)],
		'GET /api/v1/conversations': (_, query) => [200, conversationPage(mails, query)],
		'GET /api/v1/mails/counts': (_, query) => [200, mailCounts(mails, query)],
		'GET /api/v1/mails/senders': (_, query) => [200, mailSenders(mails, query)],
		'POST /api/v1/mails/read': (body) => {
			const { ids, read } = body as Schemas['MarkManyReadRequest'];
			mark(ids, read);
			return [202, { job_id: markJob.id }];
		},
		'POST /api/v1/mails/lock': (body) => {
			const { ids, locked } = body as Schemas['LockMailsRequest'];
			lock(ids, locked);
			return [202, { job_id: markJob.id }];
		},
		'POST /api/v1/mails/confirm-spam': (body) => {
			const { ids, confirmed } = body as Schemas['ConfirmSpamRequest'];
			const changed = mails
				.filter((mail) => ids.includes(mail.id) && mail.location === 'junk')
				.filter((mail) => mail.spam_confirmed !== confirmed)
				.map((mail) => mail.id);
			mails = mails.map((mail) =>
				changed.includes(mail.id) ? { ...mail, spam_confirmed: confirmed } : mail
			);
			return [200, { changed } satisfies Schemas['SpamConfirmedDto']];
		},
		'POST /api/v1/mails/settle': (body) => {
			const { ids, settled } = body as Schemas['SettleRequest'];
			mails = mails.map((mail) => {
				if (!ids.includes(mail.id)) return mail;
				const was = followed?.find((one) => one.id === mail.id);
				return {
					...mail,
					to_reply: !settled && was?.to_reply === true,
					waiting: !settled && was?.waiting === true
				};
			});
			publish({ type: 'mails_changed' });
			return [200, { changed: ids } satisfies Schemas['SettledDto']];
		},
		'POST /api/v1/mails/leave-out': (body) => {
			const { ids, left_out } = body as Schemas['LeaveOutRequest'];
			const changed = mails
				.filter((mail) => ids.includes(mail.id) && mail.location !== 'sent')
				.filter((mail) => mail.left_out !== left_out)
				.map((mail) => mail.id);
			mails = mails.map((mail) => (changed.includes(mail.id) ? { ...mail, left_out } : mail));
			if (changed.length > 0) publish({ type: 'mails_changed' });
			return [200, { changed } satisfies Schemas['LeftOutDto']];
		},
		'GET /api/v1/jobs/20': () => [200, markJob],
		'POST /api/v1/mails/move': (body) => {
			const { ids, to } = body as Schemas['MoveMailsRequest'];
			return move(ids, to);
		},
		'GET /api/v1/mails/archive-sender': (_, query) => [
			200,
			{ count: archivable(query.get('sender')).length }
		],
		'POST /api/v1/mails/archive-sender': (body) => {
			const { sender } = body as Schemas['ArchiveSenderDto'];
			return move(
				archivable(sender).map(({ id }) => id),
				'archive'
			);
		}
	};
	const server = createServer((request, response) => {
		const { pathname: path, searchParams } = new URL(request.url ?? '/', 'http://localhost');
		if (path === '/api/v1/events') {
			// Stays open, as the server's stream does.
			response.writeHead(200, { 'content-type': 'text/event-stream' }).write(': open\n\n');
			streams.add(response);
			response.on('close', () => streams.delete(response));
			return;
		}
		// Without a bearer token, as the iframe asks for them.
		if (path.startsWith('/api/v1/mail-views/')) {
			const token = searchParams.get('t') ?? '';
			const mail = byId(views.get(token) ?? 0);
			const number = searchParams.get('n');
			const picture = /^\d+$/.test(number ?? '') ? pictures[Number(number)] : undefined;
			if (mail && path.endsWith('/document')) {
				const remote = searchParams.get('images') === '1';
				response.writeHead(200, DOCUMENT_HEADERS).end(documentOf(mail, token, remote));
			} else if (mail && path.endsWith('/image') && picture) {
				response.writeHead(200, IMAGE_HEADERS).end(picture);
			} else response.writeHead(404).end();
			return;
		}
		// The same: the browser itself asks for the file.
		if (path === '/api/v1/attachments/download') {
			const [mail, file] = (searchParams.get('t') ?? '').split('-');
			const found = FILES[Number(mail)]?.find((one) => one.id === file);
			if (!found) {
				refused.add(searchParams.get('t') ?? '');
				response.writeHead(404).end();
			} else {
				response
					.writeHead(200, {
						'content-type': 'application/octet-stream',
						'content-disposition': `attachment; filename*=UTF-8''${encodeURIComponent(found.name)}`,
						'content-security-policy': "default-src 'none'; sandbox",
						'x-content-type-options': 'nosniff',
						'content-length': found.bytes.length,
						'referrer-policy': 'no-referrer',
						'cross-origin-resource-policy': 'same-origin',
						'cache-control': 'no-store'
					})
					.end(found.bytes);
			}
			return;
		}
		if (path.startsWith('/api/')) {
			const route = `${request.method} ${path}`;
			if (failing && path.startsWith('/api/v1/mails')) {
				json(response, 503, { error: { code: 'provider_unavailable', message: 'invented' } });
				return;
			}
			if (route === 'POST /api/v1/sync/watch') {
				response.writeHead(204).end();
				return;
			}
			const label = /^(PUT|DELETE) \/api\/v1\/tags\/([^/]+)$/.exec(route);
			if (label) {
				withBody(request, (body) => {
					const [, method, key] = label;
					if (method === 'PUT') {
						json(response, ...labels.update(key, JSON.parse(body) as Schemas['TagUpdateDto']));
					} else {
						labels.remove(key, searchParams.get('move_to'));
						response.writeHead(204).end();
					}
				});
				return;
			}
			const revoked = /^DELETE \/api\/v1\/devices\/(\d+)$/.exec(route);
			if (revoked) {
				if (paired.revoke(Number(revoked[1]))) response.writeHead(204).end();
				else json(response, 404, { error: { code: 'not_found' } });
				return;
			}
			const one = /^PUT \/api\/v1\/mails\/(\d+)\/read$/.exec(route);
			if (one) {
				withBody(request, (body) => {
					mark([Number(one[1])], (JSON.parse(body) as Schemas['MarkReadRequest']).read);
					response.writeHead(204).end();
				});
				return;
			}
			const held = /^PUT \/api\/v1\/mails\/(\d+)\/lock$/.exec(route);
			if (held) {
				withBody(request, (body) => {
					lock([Number(held[1])], (JSON.parse(body) as Schemas['LockMailRequest']).locked);
					json(response, 200, { mailbox: 'written' } satisfies Schemas['MailLockDto']);
				});
				return;
			}
			const silent = /^PUT \/api\/v1\/mails\/(\d+)\/mute$/.exec(route);
			if (silent) {
				withBody(request, (body) => {
					const { muted } = JSON.parse(body) as Schemas['MuteMailRequest'];
					json(response, 200, mute(Number(silent[1]), muted));
				});
				return;
			}
			const trusting = /^(GET|POST) \/api\/v1\/mails\/(\d+)\/trust-sender$/.exec(route);
			if (trusting && byId(Number(trusting[2]))) {
				json(response, ...trust(Number(trusting[2]), trusting[1] === 'POST'));
				return;
			}
			const tagged = /^PUT \/api\/v1\/mails\/(\d+)\/tag$/.exec(route);
			if (tagged) {
				withBody(request, (body) => {
					const asked = JSON.parse(body) as Schemas['CorrectTagRequest'];
					json(response, 200, correct(Number(tagged[1]), asked));
				});
				return;
			}
			const flagged = /^PUT \/api\/v1\/mails\/(\d+)\/phishing$/.exec(route);
			if (flagged) {
				withBody(request, (body) => {
					const { phishing } = JSON.parse(body) as Schemas['FlagPhishingRequest'];
					const id = Number(flagged[1]);
					mails = mails.map((one) => (one.id === id ? { ...one, is_phishing: phishing } : one));
					response.writeHead(204).end();
				});
				return;
			}
			const mail = /^GET \/api\/v1\/mails\/(\d+)$/.exec(route);
			const found = mail && byId(Number(mail[1]));
			if (found) {
				json(response, 200, factsNow(found));
				return;
			}
			const thread = /^GET \/api\/v1\/mails\/(\d+)\/conversation$/.exec(route);
			const conversation = thread && conversationOf(mails, Number(thread[1]));
			if (conversation) {
				json(response, 200, conversation);
				return;
			}
			const files = /^GET \/api\/v1\/mails\/(\d+)\/attachments$/.exec(route);
			if (files) {
				const all = FILES[Number(files[1])] ?? [];
				json(response, 200, {
					files: all.map(({ id, name, size, warning, download, in_text }) => ({
						id,
						name,
						size,
						warning,
						download,
						in_text
					})),
					complete: true
				} satisfies Schemas['AttachmentListDto']);
				return;
			}
			const linked = /^POST \/api\/v1\/mails\/(\d+)\/attachment-links$/.exec(route);
			if (linked) {
				withBody(request, (body) => {
					const asked = JSON.parse(body) as Schemas['NewAttachmentLinkDto'];
					const file = FILES[Number(linked[1])]?.find((one) => one.id === asked.attachment_id);
					if (!file) json(response, 404, { error: { code: 'attachment_not_found' } });
					else if (file.download !== 'yes') {
						const large = file.download === 'too_large';
						const code = large ? 'attachment_too_large' : 'attachment_not_downloadable';
						json(response, large ? 413 : 409, { error: { code } });
					} else if (file.warning && !asked.confirmed) {
						json(response, 409, { error: { code: 'confirmation_required' } });
					} else {
						json(response, 200, {
							url: `/api/v1/attachments/download?t=${linked[1]}-${file.id}`,
							expires_at: new Date(Date.now() + 5 * 60_000).toISOString()
						} satisfies Schemas['AttachmentLinkDto']);
					}
				});
				return;
			}
			const view = /^POST \/api\/v1\/mails\/(\d+)\/view$/.exec(route);
			const shown = view && byId(Number(view[1]));
			if (shown) {
				if (!factsOf(shown).formatted) {
					json(response, 403, { error: { code: 'formatted_view_refused' } });
					return;
				}
				if (shown.gone) {
					json(response, 409, { error: { code: 'mail_missing' } });
					return;
				}
				// The same view while more than 5 minutes are left, as the server.
				let one = given.get(shown.id);
				if (!one || one.until - Date.now() <= 5 * 60_000) {
					one = { token: `invented-${views.size}`, until: Date.now() + 10 * 60_000 };
					given.set(shown.id, one);
					views.set(one.token, shown.id);
				}
				json(response, 200, viewOf(shown, one.token, one.until));
				return;
			}
			const undo = /^POST \/api\/v1\/mails\/moves\/(\d+)\/undo$/.exec(route);
			if (undo) {
				// The places only: what was switched since stays.
				const places = new Map(moved.get(Number(undo[1]))?.map((mail) => [mail.id, mail.location]));
				mails = mails.map((mail) => ({ ...mail, location: places.get(mail.id) ?? mail.location }));
				trusted.delete(began.get(Number(undo[1])) ?? '');
				publish({ type: 'mails_changed' });
				json(response, 202, { job_id: 100 });
				return;
			}
			if (/^GET \/api\/v1\/jobs\/1\d\d$/.test(route)) {
				json(response, 200, { ...markJob, id: Number(path.split('/').at(-1)), kind: 'mails_move' });
				return;
			}
			const followedJob = /^GET \/api\/v1\/jobs\/(\d+)$/.exec(route);
			const resync = followedJob && sync.job(Number(followedJob[1]));
			if (resync) {
				json(response, ...resync);
				return;
			}
			const answer = inbox[route] ?? API[route];
			if (answer === undefined) json(response, 404, { error: { code: 'not_found' } });
			else if (typeof answer === 'function') {
				withBody(request, (body) => {
					const give = answer;
					json(response, ...give(body ? JSON.parse(body) : undefined, searchParams));
				});
			} else json(response, request.method === 'POST' ? 201 : 200, answer);
			return;
		}
		let file = join(directory, normalize(path));
		if (!existsSync(file) || statSync(file).isDirectory()) {
			if (extname(path) !== '') {
				response.writeHead(404).end();
				return;
			}
			file = join(directory, 'index.html');
		}
		response.writeHead(200, {
			'content-type': TYPES[extname(file)] ?? 'application/octet-stream',
			...(options.csp ? { 'content-security-policy': options.csp } : {})
		});
		createReadStream(file).pipe(response);
	});
	await new Promise<void>((resolve) => server.listen(0, '127.0.0.1', resolve));
	const { port } = server.address() as AddressInfo;
	return {
		url: `http://127.0.0.1:${port}`,
		/** Makes every request about mails fail, or work again. */
		fail: (now: boolean) => {
			failing = now;
		},
		/** Whether the address of a file with this token was asked for, and gave nothing. */
		refused: (token: string) => refused.has(token),
		/** A mail arrives, newer than the others. */
		arrive: (subject: string) => {
			const id = Math.max(...mails.map((mail) => mail.id)) + 1;
			mails = [{ ...mails[1], id, subject, received_at: new Date().toISOString() }, ...mails];
		},
		/** Sends an event to every open stream. */
		publish,
		sync,
		close: () =>
			new Promise((resolve) => {
				server.close(() => resolve());
				server.closeAllConnections();
			})
	};
}

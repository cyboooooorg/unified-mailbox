import { readFileSync } from 'node:fs';
import { afterEach, describe, expect, it } from 'vitest';
import type { components } from '../api/schema';
import { formatDateTime } from '../i18n/format';
import { locale, type Language } from '../i18n/locale.svelte';
import type { AuditEntry } from './log.svelte';
import { SENTENCES, tell, type Known } from './sentence';

type Schemas = components['schemas'];
type Action = Schemas['AuditActionDto'];
type Resource = Schemas['ResourceDto'];

const contract = JSON.parse(
	readFileSync(new URL('../../../../api/openapi.json', import.meta.url), 'utf8')
) as { components: { schemas: Record<string, { enum: string[] }> } };

const known = (language: Language = 'en', over: Partial<Known> = {}): Known => ({
	language,
	tags: [{ key: 'work', name: 'Job', description: null, color: '#1971c2' } as Schemas['TagDto']],
	accounts: [{ id: 1, email: 'ann@example.com' } as Schemas['AccountDto']],
	...over
});

const actor = (over: Partial<Schemas['AuditActorDto']> = {}): Schemas['AuditActorDto'] => ({
	kind: 'device',
	id: '1',
	label: 'Laptop',
	detail: null,
	...over
});

const entry = (
	resource: Resource,
	action: Action,
	over: Omit<Partial<AuditEntry>, 'resource'> & { id_?: string | null; label?: string | null } = {}
): AuditEntry => {
	const { id_ = '7', label = 'Hello', ...rest } = over;
	return {
		id: 1,
		at: '2026-01-05T09:00:00Z',
		actor: actor(),
		resource: { kind: resource, id: id_, label },
		account_id: null,
		action,
		changes: null,
		details: null,
		...rest
	};
};

/** A sentence without the isolation marks, which have their own test. */
const said = (one: AuditEntry, language: Language = 'en') => {
	locale.set(language);
	return tell(one, known(language)).sentence.replace(/[\u2068\u2069]/g, '');
};

afterEach(() => locale.set('en'));

const change = (field: string, after: unknown, before: unknown = null) => ({
	changes: { [field]: [before, after] }
});
const named = { label: 'Work', id_: 'work' };
const box = { label: 'ann@example.com', id_: '1' };

/** Every row of the table of the spec, in both languages. */
const TABLE: [string, AuditEntry, string, string][] = [
	[
		'tag created',
		entry('tag', 'created', named),
		'Laptop created the tag Work',
		"Laptop a créé l'étiquette Work"
	],
	[
		'tag updated',
		entry('tag', 'updated', named),
		'Laptop changed the tag Work',
		"Laptop a modifié l'étiquette Work"
	],
	[
		'tag deleted',
		entry('tag', 'deleted', named),
		'Laptop deleted the tag Work',
		"Laptop a supprimé l'étiquette Work"
	],
	[
		'sender added',
		entry('trusted_sender', 'added', { label: 'example.com' }),
		'Laptop trusted example.com',
		'Laptop a fait confiance à example.com'
	],
	[
		'sender removed',
		entry('trusted_sender', 'removed', { label: 'example.com' }),
		'Laptop no longer trusts example.com',
		'Laptop ne fait plus confiance à example.com'
	],
	[
		'device paired',
		entry('device', 'paired', { label: 'Phone' }),
		'Phone was paired',
		'Phone a été associé'
	],
	[
		'device revoked',
		entry('device', 'revoked', { label: 'Phone' }),
		'Laptop revoked the device Phone',
		"Laptop a révoqué l'appareil Phone"
	],
	[
		'device revoked by itself',
		entry('device', 'revoked', { label: 'Laptop', id_: '1' }),
		'Laptop revoked its own access',
		'Laptop a révoqué son propre accès'
	],
	[
		'pairing code',
		entry('pairing_code', 'created', { label: null, id_: null }),
		'Laptop created a pairing code',
		"Laptop a créé un code d'association"
	],
	[
		'language',
		entry('setting', 'updated', { id_: 'language', label: null, ...change('language', 'fr') }),
		'Laptop set the language to Français',
		'Laptop a choisi la langue Français'
	],
	[
		'active mode',
		entry('setting', 'updated', { id_: 'mode', ...change('mode', 'active') }),
		'Laptop switched to active mode',
		'Laptop est passé en mode actif'
	],
	[
		'simulation',
		entry('setting', 'updated', { id_: 'mode', ...change('mode', 'dry_run') }),
		'Laptop switched to simulation',
		'Laptop est passé en simulation'
	],
	[
		'sync paused',
		entry('setting', 'updated', { id_: 'autosync_paused', ...change('autosync_paused', true) }),
		'Laptop paused the automatic sync',
		'Laptop a mis en pause la synchronisation automatique'
	],
	[
		'sync resumed',
		entry('setting', 'updated', { id_: 'autosync_paused', ...change('autosync_paused', false) }),
		'Laptop resumed the automatic sync',
		'Laptop a relancé la synchronisation automatique'
	],
	[
		'purged one',
		entry('audit', 'purged', { details: { deleted: 1, retention_days: 30 } }),
		'The server removed 1 old entry from this log',
		'Le serveur a retiré 1 ancienne entrée de ce journal'
	],
	[
		'purged none',
		entry('audit', 'purged', { details: { deleted: 0, retention_days: 30 } }),
		'The server found no old entry to remove from this log',
		"Le serveur n'a trouvé aucune ancienne entrée à retirer de ce journal"
	],
	[
		'purged many',
		entry('audit', 'purged', { details: { deleted: 1200, retention_days: 30 } }),
		'The server removed 1,200 old entries from this log',
		'Le serveur a retiré 1\u202f200 anciennes entrées de ce journal'
	],
	[
		'account added',
		entry('account', 'added', box),
		'Laptop connected the mailbox ann@example.com',
		'Laptop a connecté la boîte ann@example.com'
	],
	[
		'account reconnected',
		entry('account', 'reconnected', box),
		'Laptop reconnected the mailbox ann@example.com',
		'Laptop a reconnecté la boîte ann@example.com'
	],
	[
		'account removed',
		entry('account', 'removed', box),
		'Laptop removed the mailbox ann@example.com',
		'Laptop a retiré la boîte ann@example.com'
	],
	[
		'account disconnected',
		entry('account', 'disconnected', box),
		'The mailbox ann@example.com must be connected again',
		'La boîte ann@example.com doit être reconnectée'
	],
	[
		'history on',
		entry('account', 'updated', { ...box, ...change('history_enabled', true, false) }),
		'Laptop turned on the history of ann@example.com',
		"Laptop a activé l'historique de ann@example.com"
	],
	[
		'history off',
		entry('account', 'updated', { ...box, ...change('history_enabled', false, true) }),
		'Laptop turned off the history of ann@example.com',
		"Laptop a désactivé l'historique de ann@example.com"
	],
	[
		'prune accepted',
		entry('account', 'updated', { ...box, ...change('prune_accepted', 12) }),
		'Laptop accepted that the mails gone from ann@example.com be forgotten',
		"Laptop a accepté l'oubli des mails disparus de ann@example.com"
	],
	[
		'abandoned',
		entry('account', 'classification_abandoned', {
			...box,
			details: { cause: 'stalled', unclassified: 4 }
		}),
		'Claude could not sort 4 mails of ann@example.com',
		"Claude n'a pas pu trier 4 mails de ann@example.com"
	],
	[
		'abandoned none',
		entry('account', 'classification_abandoned', { ...box, details: { unclassified: 0 } }),
		'Claude could not sort 0 mails of ann@example.com',
		"Claude n'a pas pu trier 0 mail de ann@example.com"
	],
	[
		'abandoned one',
		entry('account', 'classification_abandoned', { ...box, details: { unclassified: 1 } }),
		'Claude could not sort 1 mail of ann@example.com',
		"Claude n'a pas pu trier 1 mail de ann@example.com"
	],
	[
		'classified as unknown',
		entry('mail', 'classified', change('category', 'unknown')),
		'Laptop could not sort Hello',
		"Laptop n'a pas su classer Hello"
	],
	[
		'classified without a tag',
		entry('mail', 'classified', change('priority', 'low')),
		'Laptop sorted Hello',
		'Laptop a trié Hello'
	],
	[
		'corrected to unknown',
		entry('mail', 'corrected', change('category', 'unknown', 'work')),
		'Laptop removed the tag of Hello',
		"Laptop a retiré l'étiquette de Hello"
	],
	[
		'corrected to none',
		entry('mail', 'corrected', change('category', null, 'work')),
		'Laptop removed the tag of Hello',
		"Laptop a retiré l'étiquette de Hello"
	],
	[
		'corrected, phishing alone: reported',
		entry('mail', 'corrected', change('is_phishing', true, false)),
		'Laptop reported Hello as phishing',
		"Laptop a signalé Hello comme de l'hameçonnage"
	],
	[
		'corrected, phishing alone: cleared',
		entry('mail', 'corrected', change('is_phishing', false, true)),
		'Laptop said that Hello is not phishing',
		"Laptop a indiqué que Hello n'est pas de l'hameçonnage"
	],
	[
		'corrected, nothing said',
		entry('mail', 'corrected', { changes: {} }),
		'Laptop changed the tag of Hello',
		"Laptop a changé l'étiquette de Hello"
	],
	[
		'classified',
		entry('mail', 'classified', change('category', 'work')),
		'Laptop sorted Hello as Job',
		'Laptop a classé Hello dans Job'
	],
	[
		'moved',
		entry('mail', 'moved', change('location', 'archive', 'inbox')),
		'Laptop moved Hello to Archive',
		'Laptop a déplacé Hello vers Archives'
	],
	[
		'moved to a folder',
		entry('mail', 'moved', {
			changes: { folder_path: [null, 'Clients/Acme'], location: ['inbox', 'folder'] }
		}),
		'Laptop moved Hello to Clients/Acme',
		'Laptop a déplacé Hello vers Clients/Acme'
	],
	[
		'moved between folders',
		entry('mail', 'moved', change('folder_path', 'Clients/B', 'Clients/A')),
		'Laptop moved Hello to Clients/B',
		'Laptop a déplacé Hello vers Clients/B'
	],
	[
		'moved, place unchanged',
		entry('mail', 'moved', { changes: {} }),
		'Laptop moved Hello',
		'Laptop a déplacé Hello'
	],
	[
		'moved, place unknown',
		entry('mail', 'moved', change('location', 'constructor')),
		'Laptop moved Hello',
		'Laptop a déplacé Hello'
	],
	[
		'rescued',
		entry('mail', 'rescued'),
		'Laptop took Hello out of the junk',
		'Laptop a sorti Hello des indésirables'
	],
	['locked', entry('mail', 'locked'), 'Laptop locked Hello', 'Laptop a verrouillé Hello'],
	['unlocked', entry('mail', 'unlocked'), 'Laptop unlocked Hello', 'Laptop a déverrouillé Hello'],
	[
		'muted',
		entry('mail', 'muted'),
		'Laptop muted the conversation of Hello',
		'Laptop a mis en sourdine la conversation de Hello'
	],
	[
		'unmuted',
		entry('mail', 'unmuted'),
		'Laptop unmuted the conversation of Hello',
		'Laptop a réactivé la conversation de Hello'
	],
	[
		'corrected',
		entry('mail', 'corrected', change('category', 'work', 'spam')),
		'Laptop changed the tag of Hello to Job',
		"Laptop a changé l'étiquette de Hello pour Job"
	],
	[
		'phishing flagged',
		entry('mail', 'phishing_flagged'),
		'Laptop reported Hello as phishing',
		"Laptop a signalé Hello comme de l'hameçonnage"
	],
	[
		'phishing cleared',
		entry('mail', 'phishing_cleared'),
		'Laptop said that Hello is not phishing',
		"Laptop a indiqué que Hello n'est pas de l'hameçonnage"
	],
	[
		'spam confirmed',
		entry('mail', 'spam_confirmed'),
		'Laptop confirmed Hello as spam',
		'Laptop a confirmé que Hello est un spam'
	],
	[
		'spam unconfirmed',
		entry('mail', 'spam_unconfirmed'),
		'Laptop took back the spam confirmation of Hello',
		'Laptop a annulé la confirmation de spam de Hello'
	],
	[
		'left out',
		entry('mail', 'left_out'),
		'Laptop left Hello out of the statistics',
		'Laptop a exclu Hello des statistiques'
	],
	[
		'counted again',
		entry('mail', 'counted_again'),
		'Laptop counted Hello again',
		'Laptop a réintégré Hello dans les statistiques'
	],
	[
		'settled',
		entry('mail', 'settled'),
		'Laptop settled Hello',
		'Laptop a marqué Hello comme traité'
	],
	[
		'unsettled',
		entry('mail', 'unsettled'),
		'Laptop put Hello back among the mails to follow',
		'Laptop a remis Hello dans les mails à suivre'
	],
	[
		'read',
		entry('mail', 'updated', change('is_read', true, false)),
		'Laptop marked Hello as read',
		'Laptop a marqué Hello comme lu'
	],
	[
		'unread',
		entry('mail', 'updated', change('is_read', false, true)),
		'Laptop marked Hello as unread',
		'Laptop a marqué Hello comme non lu'
	],
	[
		'pruned',
		entry('mail', 'pruned'),
		'The server forgot Hello, gone from its mailbox',
		'Le serveur a oublié Hello, disparu de sa boîte'
	]
];

describe('the sentences', () => {
	it.each(TABLE)('%s', (_, one, en, fr) => {
		expect(said(one)).toBe(en);
		expect(said(one, 'fr')).toBe(fr);
	});

	it('covers every action and every resource of the contract', () => {
		const { AuditActionDto, ResourceDto } = contract.components.schemas;
		expect(Object.keys(SENTENCES).sort()).toEqual([...AuditActionDto.enum].sort());
		const tabled = TABLE.map(([, { resource, action }]) => `${resource.kind} ${action}`);
		const written = Object.entries(SENTENCES).flatMap(([action, resources]) =>
			Object.keys(resources).map((resource) => `${resource} ${action}`)
		);
		expect([...new Set(tabled)].sort()).toEqual(written.sort());
		const resources = new Set(TABLE.map(([, one]) => one.resource.kind));
		expect([...resources].sort()).toEqual([...ResourceDto.enum].sort());
	});

	it.each([
		[actor({ kind: 'claude', id: null, label: null }), 'Claude'],
		[actor({ kind: 'mailbox', label: 'ann@example.com' }), 'ann@example.com'],
		[actor({ kind: 'system', id: 'cli', label: null }), 'The command line'],
		[actor({ kind: 'system', id: 'sync', label: null }), 'The server'],
		[actor({ kind: 'rule', id: '3', label: null }), '3']
	])('names the actor %o', (who, name) => {
		expect(said(entry('mail', 'locked', { actor: who }))).toBe(`${name} locked Hello`);
	});

	it('names an actor without id nor label by its kind', () => {
		const who = actor({ id: null, label: '' });
		expect(said(entry('mail', 'locked', { actor: who }))).toBe('device locked Hello');
	});

	it('isolates the names, without their bidirectional marks', () => {
		const one = entry('mail', 'locked', {
			actor: actor({ label: 'Lap\u202etop' }),
			label: 'Hel\u2067lo'
		});
		expect(tell(one, known()).sentence).toBe('\u2068Laptop\u2069 locked \u2068Hello\u2069');
	});

	it.each(['', null, '\u202e'])('shows the subject %o as the inbox does', (label) => {
		expect(said(entry('mail', 'locked', { label }))).toBe('Laptop locked (no subject)');
	});

	it('names what has no name of its own', () => {
		expect(said(entry('tag', 'updated', { id_: 'work', label: null }))).toBe(
			'Laptop changed the tag Work'
		);
		expect(said(entry('account', 'added', { id_: '1', label: null }))).toBe(
			'Laptop connected the mailbox ann@example.com'
		);
		expect(said(entry('trusted_sender', 'added', { id_: 'example.org', label: null }))).toBe(
			'Laptop trusted example.org'
		);
	});

	it.each([
		['mail', 'purged', 'Laptop: purged, mail Hello'],
		['setting', 'updated', 'Laptop: updated, setting Hello'],
		['account', 'updated', 'Laptop: updated, account Hello']
	] as const)('falls back to the codes for %s %s', (resource, action, sentence) => {
		expect(said(entry(resource, action))).toBe(sentence);
	});

	it('falls back to the codes for what the client does not know', () => {
		const unknown = entry('mail', 'exploded' as Action);
		expect(said(unknown)).toBe('Laptop: exploded, mail Hello');
		const other = entry('rule' as Resource, 'created', { label: null, id_: null });
		expect(said(other)).toBe('Laptop: created, rule');
	});
});

const lines = (one: AuditEntry, over: Partial<Known> = {}, language: Language = 'en') => {
	locale.set(language);
	return tell(one, known(language, over)).lines.map(({ label, before, after }) =>
		before === null ? `${label}: ${after}` : `${label}: ${before} -> ${after}`
	);
};

describe('what a row unfolds', () => {
	it('shows each change, translated, a null before alone and a null after as none', () => {
		const one = entry('tag', 'updated', {
			changes: {
				color: ['#1971c2', '#2F9E44'],
				description: ['Old', null],
				name: [null, 'Work']
			}
		});
		expect(lines(one)).toEqual(['Color: Blue -> Green', 'Description: Old -> none', 'Name: Work']);
	});

	it.each([
		['location', 'junk', 'Place: Junk'],
		['location', 'folder', 'Place: a folder'],
		['category', 'work', 'Tag: Job'],
		['category', 'spam', 'Tag: Spam'],
		['category', 'unknown', 'Tag: No tag'],
		['location', 'attic', 'Place: attic'],
		['mode', 'turbo', 'Mode: turbo'],
		['priority', 'urgent', 'Priority: urgent'],
		['engine', 'abacus', 'Engine: abacus'],
		['language', 'xx', 'Language: xx'],
		['name', 'Wo\u202erk', 'Name: Work'],
		['category', 'ta\u2067g', 'Tag: tag'],
		['language', 'en', 'Language: English'],
		['mode', 'dry_run', 'Mode: Simulation'],
		['needs_reply', true, 'Needs a reply: yes'],
		['is_phishing', false, 'Phishing: no'],
		['spam_confidence', 93, 'Spam confidence: 93%'],
		['priority', 'low', 'Priority: low'],
		['review', 'rescued', 'Review: rescued'],
		['color', '#000000', 'Color: #000000']
	])('translates %s %s', (field, value, text) => {
		expect(lines(entry('mail', 'classified', change(field, value)))).toEqual([text]);
	});

	it('shows the details worth reading', () => {
		const one = entry('account', 'classification_abandoned', {
			details: {
				cause: 'permanent',
				classifier: 'api',
				code: 'gmail_invalid_grant',
				expires_at: '2026-01-05T09:00:00Z',
				gone_since: 'soon',
				mails_refiled: 1200,
				move_to: null,
				retention_days: 30,
				unclassified: 4
			}
		});
		expect(lines(one)).toEqual([
			'Cause: refused for good',
			'Classifier: api',
			'Error code: gmail_invalid_grant',
			`Expires: ${formatDateTime('2026-01-05T09:00:00Z', 'en')}`,
			'Gone since: soon',
			'Mails refiled: 1,200',
			'Mails moved to: none',
			'Days kept: 30',
			'Mails not sorted: 4'
		]);
		const refiled = entry('tag', 'deleted', { details: { move_to: 'work' } });
		expect(lines(refiled, {}, 'fr')).toEqual(['Mails reclassés dans: Job']);
	});

	it('leaves to the sentence how many entries a purge removed', () => {
		const one = entry('audit', 'purged', { details: { deleted: 3, retention_days: 30 } });
		expect(lines(one)).toEqual(['Days kept: 30']);
	});

	it('hides no field, value or detail it does not know', () => {
		const one = entry('mail', 'moved', {
			changes: { shade: ['dim', { deep: 1 }] },
			details: { constructor: 'x', flag: true }
		});
		expect(lines(one)).toEqual(['shade: dim -> {"deep":1}', 'constructor: x', 'flag: yes']);
	});

	it('removes the bidirectional marks of tag names and unknown fields', () => {
		const tags = [{ key: 'work', name: 'J\u202eob' }] as Schemas['TagDto'][];
		const one = entry('mail', 'classified', {
			changes: { category: [null, 'work'], 'sh\u202eade': [null, 'x'] }
		});
		expect(lines(one, { tags })).toEqual(['Tag: Job', 'shade: x']);
	});

	it('shows what it does not know of how Claude was run', () => {
		const one = entry('mail', 'classified', {
			actor: actor({ kind: 'claude', id: null, label: null, detail: { turns: 3 } })
		});
		expect(lines(one)).toEqual(['turns: 3']);
	});

	it('tells a move out of a folder', () => {
		const one = entry('mail', 'moved', {
			changes: { folder_path: ['A', null], location: ['folder', 'inbox'] }
		});
		expect(said(one)).toBe('Laptop moved Hello to Inbox');
		expect(lines(one)).toEqual(['Folder: A -> none', 'Place: a folder -> Inbox']);
	});

	it('tells what a rescue changed', () => {
		const one = entry('mail', 'rescued', {
			changes: { location: ['junk', 'inbox'], review: [null, 'rescued'] }
		});
		expect(lines(one)).toEqual(['Place: Junk -> Inbox', 'Review: rescued']);
	});

	it('names an account that is gone by its id', () => {
		const two = [
			{ id: 1, email: 'ann@example.com' },
			{ id: 2, email: 'bob@example.com' }
		] as Schemas['AccountDto'][];
		const mail = entry('mail', 'locked', { account_id: 9 });
		expect(lines(mail, { accounts: two })).toEqual(['Account: Account 9']);
		expect(said(entry('account', 'added', { id_: '9', label: null }))).toBe(
			'Laptop connected the mailbox Account 9'
		);
	});

	it.each([
		['no changes', {}],
		['empty changes', { changes: {}, details: {} }]
	])('shows nothing for %s', (_, over) => {
		expect(lines(entry('mail', 'locked', over))).toEqual([]);
	});

	const claude = (detail: Record<string, unknown>) =>
		entry('mail', 'classified', {
			actor: actor({ kind: 'claude', id: null, label: null, detail })
		});

	it('tells how Claude was run', () => {
		const full = claude({
			engine: 'claude_code',
			model: 'haiku',
			effort: 'low',
			served_model: 'haiku-2'
		});
		expect(lines(full)).toEqual([
			'Model: haiku',
			'Effort: low',
			'Engine: Claude Code',
			'Model served: haiku-2'
		]);
		const short = claude({ engine: 'api', model: 'haiku', effort: null, served_model: 'haiku' });
		expect(lines(short)).toEqual(['Model: haiku', 'Engine: API']);
	});

	it('names the account of a mail when there are several', () => {
		const one = entry('mail', 'locked', { account_id: 1 });
		const two = [
			{ id: 1, email: 'ann@example.com' },
			{ id: 2, email: 'bob@example.com' }
		] as Schemas['AccountDto'][];
		expect(lines(one)).toEqual([]);
		expect(lines(one, { accounts: two })).toEqual(['Account: ann@example.com']);
		expect(lines(entry('tag', 'updated', { account_id: 1 }), { accounts: two })).toEqual([]);
		// Its mail is on screen, with its account.
		expect(lines(one, { accounts: two, thisMail: true })).toEqual([]);
	});
});

describe('beside its mail', () => {
	it.each([
		['en', 'moved', 'Laptop moved this mail to Archive'],
		['fr', 'moved', 'Laptop a déplacé ce mail vers Archives'],
		['fr', 'muted', 'Laptop a mis en sourdine la conversation de ce mail'],
		['fr', 'pruned', 'Le serveur a oublié ce mail, disparu de sa boîte']
	] as const)('names no mail and leads nowhere, in %s: %s', (language, action, sentence) => {
		locale.set(language);
		const one = entry('mail', action, action === 'moved' ? change('location', 'archive') : {});
		const told = tell(one, known(language, { thisMail: true }));
		expect(told.sentence.replace(/[\u2068\u2069]/g, '')).toBe(sentence);
		expect(told.link).toBeNull();
	});
});

describe('where a row leads', () => {
	const href = (one: AuditEntry) => tell(one, known()).link?.href ?? null;

	it.each([
		['tag', 'updated', 'work', '/settings/tag?key=work'],
		['tag', 'updated', 'gone', null],
		['tag', 'deleted', 'work', null],
		['mail', 'moved', '42', '/inbox?mail=42'],
		['mail', 'pruned', '42', null],
		['mail', 'moved', 'x', null],
		['mail', 'moved', null, null],
		['account', 'reconnected', '1', '/settings#accounts'],
		['account', 'reconnected', '9', null],
		['account', 'removed', '1', null],
		['trusted_sender', 'removed', 'example.com', null],
		['device', 'paired', '1', null]
	] as const)('%s %s %s', (resource, action, id, expected) => {
		expect(href(entry(resource, action, { id_: id }))).toBe(expected);
	});
});

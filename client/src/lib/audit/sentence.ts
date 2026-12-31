/** An entry of the log, in words: its sentence, what it unfolds, and where it leads. */
import { m } from '#lib/paraglide/messages.js';
import type { components } from '../api/schema';
import { isolated, withoutBidi } from '../i18n/bidi';
import { formatDateTime, formatNumber } from '../i18n/format';
import { LANGUAGE_NAMES, type Language } from '../i18n/locale.svelte';
import { PLACE_NAMES, tagName } from '../inbox/names';
import { TAG_COLORS } from '../settings/tags';
import type { Resource } from './address';
import type { AuditEntry } from './log.svelte';

type Schemas = components['schemas'];
type Action = Schemas['AuditActionDto'];

export interface Known {
	tags: Schemas['TagDto'][];
	accounts: Schemas['AccountDto'][];
	language: Language;
	/** The mail is on screen: its name, its account and the way to it say nothing new. */
	thisMail?: boolean;
}

/** A field that was changed, or a fact: `before` is `null` when there is only a value. */
export interface Line {
	label: string;
	before: string | null;
	after: string;
}

export interface Link {
	href: string;
	label: string;
}

export interface Told {
	sentence: string;
	lines: Line[];
	link: Link | null;
}

/** An own property only: a code such as `constructor` is just unknown. */
const own = <T>(table: Record<string, T>, key: unknown): T | undefined =>
	typeof key === 'string' && Object.hasOwn(table, key) ? table[key] : undefined;

/** A value of the log, as it is when nothing better is known. */
const raw = (value: unknown): string =>
	typeof value === 'string' ? withoutBidi(value) : JSON.stringify(value);

const yesNo = (on: boolean): string => (on ? m.audit_yes() : m.audit_no());

const PLACES: Record<string, () => string> = { ...PLACE_NAMES, folder: () => m.audit_folder() };
const MODES: Record<string, () => string> = {
	dry_run: () => m.mode_simulation(),
	active: () => m.mode_active()
};
const PRIORITIES: Record<string, () => string> = {
	high: () => m.audit_priority_high(),
	normal: () => m.audit_priority_normal(),
	low: () => m.audit_priority_low()
};
const REVIEWS: Record<string, () => string> = {
	rescued: () => m.audit_review_rescued(),
	confirmed: () => m.audit_review_confirmed()
};
const CAUSES: Record<string, () => string> = {
	permanent: () => m.audit_cause_permanent(),
	stalled: () => m.audit_cause_stalled()
};
const ENGINES: Record<string, () => string> = {
	api: () => 'API',
	claude_code: () => 'Claude Code'
};

const tagValue = (value: unknown, { tags }: Known): string => {
	if (value === 'unknown') return m.filters_untagged();
	return typeof value === 'string' ? withoutBidi(tagName(value, tags)) : raw(value);
};

const named = (table: Record<string, () => string>) => (value: unknown) =>
	own(table, value)?.() ?? raw(value);

const date = (value: unknown, { language }: Known): string =>
	typeof value === 'string' && !Number.isNaN(Date.parse(value))
		? formatDateTime(value, language)
		: raw(value);

interface Field {
	label: () => string;
	/** How a value that is not `null` reads; without it, as its type says. */
	show?: (value: unknown, known: Known) => string;
}

/** The fields of the changes and of the details the client knows. */
const FIELDS: Record<string, Field> = {
	name: { label: () => m.audit_field_name() },
	description: { label: () => m.audit_field_description() },
	color: {
		label: () => m.audit_field_color(),
		show: (value) =>
			TAG_COLORS.find((one) => one.value === String(value).toLowerCase())?.name() ?? raw(value)
	},
	location: { label: () => m.audit_field_location(), show: named(PLACES) },
	folder_path: { label: () => m.audit_field_folder_path() },
	review: { label: () => m.audit_field_review(), show: named(REVIEWS) },
	category: { label: () => m.audit_field_category(), show: tagValue },
	priority: { label: () => m.audit_field_priority(), show: named(PRIORITIES) },
	needs_reply: { label: () => m.audit_field_needs_reply() },
	is_phishing: { label: () => m.audit_field_is_phishing() },
	spam_confidence: {
		label: () => m.audit_field_spam_confidence(),
		show: (value, { language }) =>
			typeof value === 'number'
				? new Intl.NumberFormat(language, { style: 'percent' }).format(value / 100)
				: raw(value)
	},
	is_read: { label: () => m.audit_field_is_read() },
	locked: { label: () => m.audit_field_locked() },
	language: {
		label: () => m.audit_field_language(),
		show: (value) => own<string>(LANGUAGE_NAMES, value) ?? raw(value)
	},
	mode: { label: () => m.audit_field_mode(), show: named(MODES) },
	autosync_paused: { label: () => m.audit_field_autosync_paused() },
	history_enabled: { label: () => m.audit_field_history_enabled() },
	prune_accepted: { label: () => m.audit_field_prune_accepted() },
	expires_at: { label: () => m.audit_field_expires_at(), show: date },
	gone_since: { label: () => m.audit_field_gone_since(), show: date },
	retention_days: { label: () => m.audit_field_retention_days() },
	move_to: { label: () => m.audit_field_move_to(), show: tagValue },
	mails_refiled: { label: () => m.audit_field_mails_refiled() },
	code: { label: () => m.audit_field_code() },
	cause: { label: () => m.audit_field_cause(), show: named(CAUSES) },
	unclassified: { label: () => m.audit_field_unclassified() },
	classifier: { label: () => m.audit_field_classifier() },
	model: { label: () => m.audit_field_model() },
	effort: { label: () => m.audit_field_effort() },
	engine: { label: () => m.audit_field_engine(), show: named(ENGINES) },
	served_model: { label: () => m.audit_field_served_model() }
};

function valueText(field: string, value: unknown, known: Known): string {
	if (value === null) return m.audit_none();
	const show = own(FIELDS, field)?.show;
	if (show) return show(value, known);
	if (typeof value === 'boolean') return yesNo(value);
	if (typeof value === 'number') return formatNumber(value, known.language);
	return raw(value);
}

const line = (field: string, before: unknown, after: unknown, known: Known): Line => ({
	label: own(FIELDS, field)?.label() ?? withoutBidi(field),
	before: before === null ? null : valueText(field, before, known),
	after: valueText(field, after, known)
});

function actorName({ kind, id, label }: Schemas['AuditActorDto']): string {
	if (kind === 'claude') return 'Claude';
	if (kind === 'system') return id === 'cli' ? m.audit_actor_cli() : m.audit_actor_server();
	const name = withoutBidi(label);
	return name ? isolated(name) : withoutBidi(id ?? kind);
}

const accountEmail = (id: number, { accounts }: Known): string =>
	accounts.find((account) => account.id === id)?.email ?? `${m.filters_account()} ${id}`;

/** What was changed, by the name it had then. */
function resourceName({ resource }: AuditEntry, known: Known): string {
	const { kind, id } = resource;
	const label = withoutBidi(resource.label);
	if (kind === 'mail') {
		return known.thisMail ? m.audit_this_mail() : isolated(label || m.mail_no_subject());
	}
	let name = label;
	// A default tag never renamed had no name of its own.
	if (!name && kind === 'tag' && id !== null) name = tagName(id, []);
	if (!name && kind === 'account' && id !== null) name = accountEmail(Number(id), known);
	if (!name) name = withoutBidi(id);
	return name ? isolated(name) : '';
}

interface Context {
	entry: AuditEntry;
	known: Known;
	/** The actor and what was changed, ready for a sentence. */
	who: { actor: string; name: string };
	/** The value a field was given. */
	after: (field: string) => unknown;
	detail: (field: string) => unknown;
}

/** `null`: the entry says something this sentence does not cover. */
type Sentence = (context: Context) => string | null;

const says =
	(message: (who: Context['who']) => string): Sentence =>
	({ who }) =>
		message(who);

const counted = (
	value: unknown,
	{ language }: Known
): { count: number; countText: string } | null =>
	typeof value === 'number' ? { count: value, countText: formatNumber(value, language) } : null;

function settingSentence({ entry, who, after }: Context): string | null {
	const { id } = entry.resource;
	const value = id === null ? undefined : after(id);
	if (id === 'language' && typeof value === 'string') {
		const language = own<string>(LANGUAGE_NAMES, value) ?? withoutBidi(value);
		return m.audit_language({ ...who, value: language });
	}
	if (id === 'mode' && value === 'active') return m.audit_mode_active(who);
	if (id === 'mode' && value === 'dry_run') return m.audit_mode_simulation(who);
	if (id === 'autosync_paused' && value === true) return m.audit_sync_paused(who);
	if (id === 'autosync_paused' && value === false) return m.audit_sync_resumed(who);
	return null;
}

function movedSentence({ who, after, known }: Context): string {
	const location = after('location');
	const path = after('folder_path');
	// Within the folders, only the path changes.
	if (typeof path === 'string' && (location === 'folder' || location === undefined)) {
		return m.audit_moved_to({ ...who, place: isolated(path) });
	}
	const place = location === 'folder' ? undefined : own(PLACE_NAMES, location)?.();
	return place
		? m.audit_moved_to({ ...who, place: valueText('location', location, known) })
		: m.audit_moved(who);
}

/** A tag in a sentence: its name, isolated. */
const sortedAs = (value: unknown, known: Known): string | null =>
	typeof value === 'string' ? isolated(tagValue(value, known)) : null;

/** A new action of the contract does not compile until it has its sentences here. */
export const SENTENCES: Record<Action, Partial<Record<Resource, Sentence>>> = {
	created: {
		tag: says((who) => m.audit_tag_created(who)),
		pairing_code: says((who) => m.audit_pairing_code(who))
	},
	updated: {
		tag: says((who) => m.audit_tag_updated(who)),
		setting: settingSentence,
		account: ({ who, after }) => {
			const history = after('history_enabled');
			if (history === true) return m.audit_history_on(who);
			if (history === false) return m.audit_history_off(who);
			return after('prune_accepted') === undefined ? null : m.audit_prune_accepted(who);
		},
		mail: ({ who, after }) => {
			const read = after('is_read');
			if (read === true) return m.audit_read(who);
			return read === false ? m.audit_unread(who) : null;
		}
	},
	deleted: { tag: says((who) => m.audit_tag_deleted(who)) },
	added: {
		trusted_sender: says((who) => m.audit_sender_added(who)),
		account: says((who) => m.audit_account_added(who))
	},
	removed: {
		trusted_sender: says((who) => m.audit_sender_removed(who)),
		account: says((who) => m.audit_account_removed(who))
	},
	paired: { device: says((who) => m.audit_device_paired(who)) },
	revoked: {
		device: ({ entry: { actor, resource }, who }) =>
			actor.kind === 'device' && actor.id === resource.id
				? m.audit_device_revoked_own(who)
				: m.audit_device_revoked(who)
	},
	purged: {
		audit: ({ detail, known }) => {
			const deleted = counted(detail('deleted'), known);
			if (deleted?.count === 0) return m.audit_purged_none();
			return deleted && m.audit_purged(deleted);
		}
	},
	reconnected: { account: says((who) => m.audit_account_reconnected(who)) },
	disconnected: { account: says((who) => m.audit_account_disconnected(who)) },
	classified: {
		mail: ({ who, after, known }) => {
			const category = after('category');
			if (category === 'unknown') return m.audit_unsorted(who);
			const tag = sortedAs(category, known);
			return tag ? m.audit_classified({ ...who, tag }) : m.audit_classified_untagged(who);
		}
	},
	moved: { mail: movedSentence },
	rescued: { mail: says((who) => m.audit_rescued(who)) },
	locked: { mail: says((who) => m.audit_locked(who)) },
	unlocked: { mail: says((who) => m.audit_unlocked(who)) },
	muted: { mail: says((who) => m.audit_muted(who)) },
	unmuted: { mail: says((who) => m.audit_unmuted(who)) },
	corrected: {
		mail: ({ who, after, known }) => {
			const category = after('category');
			if (category === 'unknown' || category === null) return m.audit_tag_removed(who);
			const tag = sortedAs(category, known);
			if (tag) return m.audit_corrected({ ...who, tag });
			// A correction of the phishing verdict alone leaves the tag.
			const phishing = after('is_phishing');
			if (phishing === true) return m.audit_phishing_flagged(who);
			if (phishing === false) return m.audit_phishing_cleared(who);
			return m.audit_corrected_untagged(who);
		}
	},
	phishing_flagged: { mail: says((who) => m.audit_phishing_flagged(who)) },
	phishing_cleared: { mail: says((who) => m.audit_phishing_cleared(who)) },
	spam_confirmed: { mail: says((who) => m.audit_spam_confirmed(who)) },
	spam_unconfirmed: { mail: says((who) => m.audit_spam_unconfirmed(who)) },
	left_out: { mail: says((who) => m.audit_left_out(who)) },
	counted_again: { mail: says((who) => m.audit_counted_again(who)) },
	settled: { mail: says((who) => m.audit_settled(who)) },
	unsettled: { mail: says((who) => m.audit_unsettled(who)) },
	pruned: { mail: says((who) => m.audit_pruned(who)) },
	classification_abandoned: {
		account: ({ who, detail, known }) => {
			const mails = counted(detail('unclassified'), known);
			return mails && m.audit_abandoned({ ...mails, name: who.name });
		}
	}
};

function linesOf(entry: AuditEntry, known: Known): Line[] {
	const lines = Object.entries(entry.changes ?? {}).map(([field, [before, after]]) =>
		line(field, before, after, known)
	);
	for (const [field, value] of Object.entries(entry.details ?? {})) {
		// The sentence of a purge says how many entries went.
		if (entry.resource.kind === 'audit' && field === 'deleted') continue;
		lines.push(line(field, null, value, known));
	}
	const { kind, detail } = entry.actor;
	if (kind === 'claude' && detail) {
		const { model, effort, engine, served_model, ...others } = detail;
		const facts = {
			model,
			effort,
			engine,
			served_model: served_model === model ? null : served_model,
			...others
		};
		for (const [field, value] of Object.entries(facts)) {
			if (value != null) lines.push(line(field, null, value, known));
		}
	}
	const manyAccounts = known.accounts.length > 1 && !known.thisMail;
	if (entry.resource.kind === 'mail' && entry.account_id !== null && manyAccounts) {
		lines.push({
			label: m.audit_field_account(),
			before: null,
			after: accountEmail(entry.account_id, known)
		});
	}
	return lines;
}

/** Where the row may lead: only to what may still exist. */
function linkOf({ action, resource, account_id }: AuditEntry, known: Known): Link | null {
	const { kind, id } = resource;
	if (action === 'deleted' || action === 'removed' || action === 'pruned' || id === null) {
		return null;
	}
	if (kind === 'tag' && known.tags.some((tag) => tag.key === id)) {
		return { href: `/settings/tag?key=${encodeURIComponent(id)}`, label: m.audit_see_tag() };
	}
	if (kind === 'mail' && !known.thisMail && /^[1-9]\d*$/.test(id)) {
		return { href: `/inbox?mail=${id}`, label: m.audit_see_mail() };
	}
	const account = account_id ?? Number(id);
	if (kind === 'account' && known.accounts.some((one) => one.id === account)) {
		return { href: '/settings#accounts', label: m.audit_see_account() };
	}
	return null;
}

export function tell(entry: AuditEntry, known: Known): Told {
	const { action, resource, changes, details } = entry;
	const who = { actor: actorName(entry.actor), name: resourceName(entry, known) };
	const context: Context = {
		entry,
		known,
		who,
		after: (field) => own(changes ?? {}, field)?.[1],
		detail: (field) => own(details ?? {}, field)
	};
	const sentence =
		own(own(SENTENCES, action) ?? {}, resource.kind)?.(context) ??
		// An action unknown for its resource: the codes, so that the log hides nothing.
		m.audit_other({ ...who, action, resource: resource.kind }).trim();
	return { sentence, lines: linesOf(entry, known), link: linkOf(entry, known) };
}

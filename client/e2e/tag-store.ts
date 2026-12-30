import type { components } from '../src/lib/api/schema';
import { tags } from './mails';

type Schemas = components['schemas'];
type Tag = Schemas['TagDto'];

const failure = (status: number, code: string): [number, unknown] => [
	status,
	{ error: { code, message: 'invented' } }
];

/**
 * The tags of one fake server, which the tests edit, with the answers of
 * `server/crates/http/src/tags.rs`. The mails are those the server holds now.
 */
export function fakeTags(
	mails: () => Schemas['MailDto'][],
	retag: (from: string, to: string | null) => void,
	publish: (event: Schemas['EventDto']) => void
) {
	let known: Tag[] = tags.map((tag) => ({ ...tag }));
	const counted = (tag: Tag): Tag => ({
		...tag,
		mail_count: mails().filter((mail) => mail.tag === tag.key && mail.location !== 'trash').length
	});
	const changed = () => publish({ type: 'tags_changed' });
	/** Only the stored names count: an untouched default has none. */
	const taken = (name: string | null, own: string | null) =>
		name !== null &&
		known.some((tag) => tag.key !== own && tag.name?.toLowerCase() === name.trim().toLowerCase());
	/** As the server: accents stripped, the rest of what is not ASCII dropped. */
	const derived = (name: string) => {
		const ascii = name.normalize('NFKD').replace(/[^ -~]/g, '');
		const slug = ascii
			.toLowerCase()
			.replace(/[^a-z0-9]+/g, '-')
			.replace(/^-|-$/g, '');
		let key = slug || 'tag';
		for (let next = 2; known.some((tag) => tag.key === key); next++) key = `${slug}-${next}`;
		return key;
	};

	return {
		list: (): [number, unknown] => [200, known.map(counted)],
		create(body: Schemas['TagCreateDto']): [number, unknown] {
			if (taken(body.name, null)) return failure(409, 'tag_name_taken');
			const tag: Tag = {
				key: derived(body.name),
				name: body.name.trim(),
				description: body.description.trim(),
				color: (body.color ?? '#868e96').toLowerCase(),
				is_default: false,
				deletable: true,
				mail_count: 0
			};
			known = [...known, tag];
			changed();
			return [201, tag];
		},
		update(key: string, body: Schemas['TagUpdateDto']): [number, unknown] {
			const tag = known.find((one) => one.key === key)!;
			// A tag of the user has no translated text to fall back to.
			if (!tag.is_default && (body.name === null || body.description === null)) {
				return failure(422, 'invalid_request');
			}
			if (taken(body.name, key)) return failure(409, 'tag_name_taken');
			const next = {
				...tag,
				name: body.name?.trim() ?? null,
				description: body.description?.trim() ?? null,
				color: body.color.toLowerCase()
			};
			const same =
				next.name === tag.name && next.description === tag.description && next.color === tag.color;
			if (!same) {
				known = known.map((one) => (one === tag ? next : one));
				changed();
			}
			return [200, counted(next)];
		},
		remove(key: string, moveTo: string | null): void {
			known = known.filter((one) => one.key !== key);
			retag(key, moveTo);
			changed();
		}
	};
}

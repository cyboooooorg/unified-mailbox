import type { components } from '../src/lib/api/schema';
import { tags } from './mails';

type Schemas = components['schemas'];
type Tag = Schemas['TagDto'];

const failure = (status: number, code: string): [number, unknown] => [
	status,
	{ error: { code, message: 'invented' } }
];
const fits = (text: string | null, max: number) =>
	text === null || (text.trim() !== '' && [...text.trim()].length <= max);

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
	const refused = (body: Schemas['TagUpdateDto'], own: string | null) => {
		if (!fits(body.name, 40) || !fits(body.description, 500)) {
			return failure(422, 'invalid_request');
		}
		if (!/^#[0-9a-f]{6}$/i.test(body.color)) return failure(422, 'invalid_request');
		return taken(body.name, own) ? failure(409, 'tag_name_taken') : null;
	};

	return {
		list: (): [number, unknown] => [200, known.map(counted)],
		create(body: Schemas['TagCreateDto']): [number, unknown] {
			const color = body.color ?? '#868e96';
			const no = refused({ ...body, color }, null);
			if (no) return no;
			const slug =
				body.name
					.trim()
					.toLowerCase()
					.replace(/[^a-z0-9]+/g, '-') || 'tag';
			let key = slug;
			for (let next = 2; known.some((tag) => tag.key === key); next++) key = `${slug}-${next}`;
			const tag: Tag = {
				key,
				name: body.name.trim(),
				description: body.description.trim(),
				color,
				is_default: false,
				deletable: true,
				mail_count: 0
			};
			known = [...known, tag];
			changed();
			return [201, tag];
		},
		update(key: string, body: Schemas['TagUpdateDto']): [number, unknown] {
			const tag = known.find((one) => one.key === key);
			if (!tag) return failure(404, 'not_found');
			const no = refused(body, key);
			if (no) return no;
			// A tag of the user has no translated text to fall back to.
			if (!tag.is_default && (body.name === null || body.description === null)) {
				return failure(422, 'invalid_request');
			}
			const next = {
				...tag,
				name: body.name?.trim() ?? null,
				description: body.description?.trim() ?? null,
				color: body.color
			};
			known = known.map((one) => (one === tag ? next : one));
			changed();
			return [200, counted(next)];
		},
		/** Without a body: `null` when it is done. */
		remove(key: string, moveTo: string | null): [number, unknown] | null {
			const tag = known.find((one) => one.key === key);
			if (!tag) return failure(404, 'not_found');
			if (!tag.deletable) return failure(409, 'tag_protected');
			if (moveTo !== null && (moveTo === key || !known.some((one) => one.key === moveTo))) {
				return failure(422, 'invalid_request');
			}
			known = known.filter((one) => one !== tag);
			retag(key, moveTo);
			changed();
			return null;
		}
	};
}

/**
 * The controls that turn the direction of a text round. A stranger writes names and
 * addresses: with one of these, a name can make the address beside it read as another.
 * `<bdi>` keeps what is left from moving its neighbours.
 */
const CONTROLS = /[\u061c\u200e\u200f\u202a-\u202e\u2066-\u2069]/g;

export const withoutBidi = (text: string | null | undefined): string =>
	(text ?? '').replace(CONTROLS, '');

/** The same where `<bdi>` cannot go, as in a sentence with a name in the middle. */
export const isolated = (text: string | null | undefined): string =>
	`\u2068${withoutBidi(text)}\u2069`;

/** The open mail in the address: `?mail=<id>`, next to the filters. */

export function openMail(search: URLSearchParams): number | null {
	const value = search.get('mail') ?? '';
	const id = /^[1-9]\d*$/.test(value) ? Number(value) : NaN;
	return Number.isSafeInteger(id) ? id : null;
}

/** The query string with that mail, or none, and the rest as it is. */
export function withMail(search: string, id: number | null): string {
	const query = new URLSearchParams(search);
	if (id === null) query.delete('mail');
	else query.set('mail', String(id));
	const text = query.toString();
	return text === '' ? '' : `?${text}`;
}

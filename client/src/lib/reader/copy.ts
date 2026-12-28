/**
 * Copies `text`. An `http:` address, as over Tailscale, has no `navigator.clipboard`:
 * it then goes through a hidden field, put beside `from` to stay inside its panel.
 * `false` when neither worked.
 */
export async function copy(text: string, from: HTMLElement): Promise<boolean> {
	try {
		await navigator.clipboard.writeText(text);
		return true;
	} catch {
		// No clipboard, or it refused.
	}
	const field = document.createElement('textarea');
	field.value = text;
	// No keyboard on a phone.
	field.readOnly = true;
	field.style.position = 'fixed';
	field.style.opacity = '0';
	(from.parentElement ?? document.body).append(field);
	try {
		field.select();
		field.setSelectionRange(0, text.length);
		return document.execCommand('copy');
	} catch {
		return false;
	} finally {
		field.remove();
		from.focus();
	}
}

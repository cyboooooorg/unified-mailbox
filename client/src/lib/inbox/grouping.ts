/** Whether the list shows one row for each conversation, kept on this device. */
const KEY = 'unified-mailbox.grouped';

/** Off when nothing was chosen here, or when it cannot be read. */
export function loadGrouped(): boolean {
	try {
		return localStorage.getItem(KEY) === 'true';
	} catch {
		return false;
	}
}

export function saveGrouped(grouped: boolean): void {
	try {
		localStorage.setItem(KEY, String(grouped));
	} catch {
		// Without storage, the choice holds until the page is left.
	}
}

/** Whether Statistics includes the mails left out of it, kept on this device. */
const KEY = 'unified-mailbox.statistics-left-out';

/** Not at first, nor when the choice cannot be read. */
export function loadIncluded(): boolean {
	try {
		return localStorage.getItem(KEY) === 'included';
	} catch {
		return false;
	}
}

export function saveIncluded(included: boolean): void {
	try {
		if (included) localStorage.setItem(KEY, 'included');
		else localStorage.removeItem(KEY);
	} catch {
		// Without storage, the choice holds until the page is left.
	}
}

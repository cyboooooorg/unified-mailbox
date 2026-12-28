/** How long a mail stays open before it counts as read. */
export const READ_MS = 1500;

/** Calls `done` after 1.5 s of visible page; the return value cancels it. */
export function readTimer(done: () => void): () => void {
	let left = READ_MS;
	let since = 0;
	let timer: ReturnType<typeof setTimeout> | undefined;

	const cancel = () => {
		clearTimeout(timer);
		timer = undefined;
		document.removeEventListener('visibilitychange', follow);
	};
	function follow() {
		if (document.visibilityState === 'visible') {
			if (timer !== undefined) return;
			since = Date.now();
			timer = setTimeout(() => {
				cancel();
				done();
			}, left);
		} else if (timer !== undefined) {
			clearTimeout(timer);
			timer = undefined;
			left -= Date.now() - since;
		}
	}
	document.addEventListener('visibilitychange', follow);
	follow();
	return cancel;
}

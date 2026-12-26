/** Leaves the app for another site. On its own, so that a test can stay on its page. */
export function leave(url: string): void {
	location.assign(url);
}

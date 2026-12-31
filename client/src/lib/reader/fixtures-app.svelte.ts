/** For the component tests: `$app/state` and the history, as far as the inbox reads them. */
import { SvelteURL } from 'svelte/reactivity';

const start: Record<string, unknown> = {};

export const page = $state({ url: new SvelteURL('http://localhost/inbox'), state: start });

export const entries: { path: string; state: Record<string, unknown> }[] = [];

function show() {
	const { path, state } = entries.at(-1)!;
	page.url = new SvelteURL(path, 'http://localhost');
	page.state = state;
}

/** The address the test starts on. */
export function arrive(search: string): void {
	entries.length = 0;
	entries.push({ path: `/inbox${search}`, state: {} });
	show();
}

export function navigate(
	path: string,
	options: { replace?: boolean; state?: Record<string, unknown> } = {}
): Promise<void> {
	if (options.replace) entries.pop();
	entries.push({ path, state: options.state ?? {} });
	show();
	return Promise.resolve();
}

/** As `history.go`, to the entries before. */
export function go(by: number): void {
	entries.splice(entries.length + by);
	show();
}

export const back = () => go(-1);

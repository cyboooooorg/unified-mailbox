import type { ThemeScript } from './lib/theme/theme.svelte';

// See https://svelte.dev/docs/kit/types#app.d.ts
// for information about these interfaces
declare global {
	namespace App {
		// interface Error {}
		// interface Locals {}
		// interface PageData {}
		interface PageState {
			/** How many entries lie above the list, this open mail included: closing goes back over them. */
			aboveList?: number;
			/** The same above a mail that its address opened, with no list below it. */
			aboveMail?: number;
		}
		// interface Platform {}
	}

	interface Window {
		/** Set by `static/theme.js`, which app.html loads before the app. */
		unifiedMailboxTheme: ThemeScript;
	}
}

export {};

import type { ThemeScript } from './lib/theme/theme.svelte';

// See https://svelte.dev/docs/kit/types#app.d.ts
// for information about these interfaces
declare global {
	namespace App {
		// interface Error {}
		// interface Locals {}
		// interface PageData {}
		interface PageState {
			/** The entry before this open mail is the list: closing goes back to it. */
			fromList?: boolean;
		}
		// interface Platform {}
	}

	interface Window {
		/** Set by `static/theme.js`, which app.html loads before the app. */
		unifiedMailboxTheme: ThemeScript;
	}
}

export {};

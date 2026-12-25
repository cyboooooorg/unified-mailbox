import { createSubscriber } from 'svelte/reactivity';

/** `device`: light or dark, as the device asks. */
export type Mode = 'device' | 'light' | 'dark';
export type Palette = 'highlighter' | 'ledger' | 'indigo';
export type Density = 'airy' | 'compact';

export interface Appearance {
	mode: Mode;
	palette: Palette;
	density: Density;
}

/** What `static/theme.js` offers, before the app starts. */
export interface ThemeScript {
	get(): Appearance;
	/** Applies the change, and stores it on this device. */
	set(change: Partial<Appearance>): void;
	resolved(): 'light' | 'dark';
	/** Calls `run` after each change, the device's own included. */
	subscribe(run: () => void): () => void;
}

const track = createSubscriber((update) => window.unifiedMailboxTheme.subscribe(update));

/** The appearance, for components: every rule is in `static/theme.js`. */
export const theme = {
	get appearance(): Appearance {
		track();
		return window.unifiedMailboxTheme.get();
	},
	/** The mode on screen, `device` resolved. */
	get resolvedMode(): 'light' | 'dark' {
		track();
		return window.unifiedMailboxTheme.resolved();
	},
	set(change: Partial<Appearance>): void {
		window.unifiedMailboxTheme.set(change);
	}
};

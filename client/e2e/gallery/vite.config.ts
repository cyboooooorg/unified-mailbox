import { fileURLToPath } from 'node:url';
import { paraglideVitePlugin } from '@inlang/paraglide-js';
import { svelte } from '@sveltejs/vite-plugin-svelte';
import { defineConfig } from 'vite';

const client = fileURLToPath(new URL('../..', import.meta.url));

// The page of every component, for the tests and for the eye: never part of the app.
export default defineConfig({
	root: fileURLToPath(new URL('.', import.meta.url)),
	publicDir: `${client}static`,
	plugins: [
		svelte({ configFile: false }),
		// As in the app's own vite.config.ts.
		paraglideVitePlugin({
			project: `${client}project.inlang`,
			outdir: `${client}src/lib/paraglide`,
			strategy: ['localStorage', 'preferredLanguage', 'baseLocale']
		})
	],
	build: { outDir: 'dist', emptyOutDir: true }
});

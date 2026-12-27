import { defineConfig } from 'vitest/config';
import { playwright } from '@vitest/browser-playwright';
import adapter from '@sveltejs/adapter-static';
import { sveltekit } from '@sveltejs/kit/vite';
import { paraglideVitePlugin } from '@inlang/paraglide-js';

export default defineConfig({
	plugins: [
		sveltekit({
			compilerOptions: {
				// Force runes mode for the project, except for libraries. Can be removed in svelte 6.
				runes: ({ filename }) =>
					filename.split(/[/\\]/).includes('node_modules') ? undefined : true
			},

			// An SPA: every route falls back to index.html, served by the Rust server.
			adapter: adapter({ fallback: 'index.html' }),
			// Hash mode: the build writes the script hashes into a <meta> tag, so
			// the page never needs 'unsafe-inline'.
			csp: {
				mode: 'hash',
				directives: {
					'default-src': ['self'],
					'script-src': ['self'],
					'connect-src': ['self'],
					'img-src': ['self', 'data:'],
					'object-src': ['none'],
					'base-uri': ['none'],
					'form-action': ['self'],
					// Only the style attribute of SvelteKit's route announcer, by its hash.
					// When an update of SvelteKit changes it, `npm run check:csp` gives the
					// new one.
					'style-src-attr': ['unsafe-hashes', 'sha256-S8qMpvofolR8Mpjy4kQvEm7m1q8clzU4dfDH0AmvZjo=']
				}
			}
		}),
		paraglideVitePlugin({
			project: './project.inlang',
			outdir: './src/lib/paraglide',
			strategy: ['localStorage', 'preferredLanguage', 'baseLocale']
		})
	],
	server: {
		proxy: {
			'/api': process.env.API_PROXY_TARGET ?? 'http://127.0.0.1:8000'
		}
	},
	test: {
		expect: { requireAssertions: true },
		projects: [
			{
				extends: './vite.config.ts',
				test: {
					name: 'unit',
					environment: 'node',
					include: ['src/**/*.{test,spec}.{js,ts}', 'scripts/**/*.test.ts'],
					exclude: ['src/**/*.svelte.{test,spec}.{js,ts}']
				}
			},
			{
				extends: './vite.config.ts',
				// Found while a test runs, a dependency would reload the page under it. The
				// icons are served as they are, so that a new one needs no line here.
				optimizeDeps: { include: ['bits-ui'], exclude: ['@lucide/svelte'] },
				test: {
					// Components run in real browsers: jsdom does no layout and enforces no CSP.
					name: 'browser',
					include: ['src/**/*.svelte.test.ts'],
					browser: {
						enabled: true,
						headless: true,
						screenshotFailures: false,
						provider: playwright(),
						instances: [{ browser: 'chromium' }, { browser: 'firefox' }, { browser: 'webkit' }]
					}
				}
			},
			{
				// The built app under its real policy: needs `npm run build` first.
				test: {
					name: 'e2e',
					environment: 'node',
					include: ['e2e/**/*.test.ts'],
					// Each file starts three browsers: all the files at once starve Firefox.
					maxWorkers: 2,
					testTimeout: 30_000,
					hookTimeout: 30_000
				}
			}
		]
	}
});

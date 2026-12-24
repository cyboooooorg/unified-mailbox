// The rules of the built page's Content-Security-Policy, used by check-csp.mjs.
import { createHash } from 'node:crypto';

const NO_INLINE = ['default-src', 'script-src', 'style-src', 'style-src-elem', 'style-src-attr'];

/**
 * The content of the CSP `<meta>` tag of a page, '' when it has none.
 * @param {string} html
 * @returns {string}
 */
export function readPolicy(html) {
	const meta = [...html.matchAll(/<meta\b[^>]*>/gi)]
		.map((match) => match[0])
		.find((tag) => /http-equiv=["']content-security-policy["']/i.test(tag));
	return meta?.match(/content="([^"]*)"/i)?.[1] ?? '';
}

/**
 * What is wrong with a policy, given the built JavaScript files.
 *
 * The only style attribute allowed is the one of SvelteKit's route announcer,
 * by its hash. An update of SvelteKit may change the attribute.
 * @param {string} policy
 * @param {string[]} assets
 * @returns {string[]}
 */
export function policyErrors(policy, assets) {
	/** @type {Map<string, string[]>} */
	const directives = new Map(
		policy.split(';').map((directive) => {
			const [name, ...sources] = directive.trim().split(/\s+/);
			return [name, sources];
		})
	);
	const errors = NO_INLINE.filter((name) => directives.get(name)?.includes("'unsafe-inline'")).map(
		(name) => `${name} allows 'unsafe-inline'`
	);
	if (!directives.get('script-src')?.some((source) => source.startsWith("'sha256-"))) {
		errors.push('script-src has no hash');
	}

	const style = assets
		.map((asset) => asset.match(/id="svelte-announcer"[^>]*style="([^"]*)"/)?.[1])
		.find((attribute) => attribute !== undefined);
	if (style === undefined) {
		errors.push("SvelteKit's announcer is not in the build: its style attribute cannot be checked");
		return errors;
	}
	const hash = `'sha256-${createHash('sha256').update(style).digest('base64')}'`;
	const allowed = directives.get('style-src-attr') ?? [];
	if (allowed.length !== 2 || !allowed.includes("'unsafe-hashes'") || !allowed.includes(hash)) {
		errors.push(`style-src-attr must be exactly 'unsafe-hashes' ${hash}`);
	}
	return errors;
}

import { createHash } from 'node:crypto';
import { describe, expect, it } from 'vitest';
import { policyErrors, readPolicy } from './csp.mjs';

const STYLE = 'position: absolute; width: 1px';
const HASH = `sha256-${createHash('sha256').update(STYLE).digest('base64')}`;
const ASSETS = [
	'const a = 1;',
	`t(\`<div id="svelte-announcer" aria-live="x" style="${STYLE}">\`)`
];

function policy(directives: Record<string, string> = {}): string {
	return Object.entries({
		'default-src': "'self'",
		'script-src': "'self' 'sha256-abc='",
		'style-src-attr': `'unsafe-hashes' '${HASH}'`,
		...directives
	})
		.filter(([, value]) => value !== '')
		.map(([name, value]) => `${name} ${value}`)
		.join('; ');
}

describe('readPolicy', () => {
	it('reads the policy of the <meta> tag', () => {
		const html = `<meta charset="utf-8"><meta http-equiv="content-security-policy" content="default-src 'self'">`;
		expect(readPolicy(html)).toBe("default-src 'self'");
	});

	it('gives an empty policy without the tag', () => {
		expect(readPolicy('<meta name="viewport" content="width=device-width">')).toBe('');
	});
});

describe('policyErrors', () => {
	it('accepts a hashed policy', () => {
		expect(policyErrors(policy(), ASSETS)).toEqual([]);
	});

	it('refuses an empty policy', () => {
		expect(policyErrors('', ASSETS)).not.toEqual([]);
	});

	it('wants a hash in script-src', () => {
		expect(policyErrors(policy({ 'script-src': "'self'" }), ASSETS)).toEqual([
			'script-src has no hash'
		]);
	});

	it.each(['default-src', 'script-src', 'style-src', 'style-src-elem', 'style-src-attr'])(
		"refuses 'unsafe-inline' in %s",
		(name) => {
			const value = `'sha256-abc=' 'unsafe-hashes' '${HASH}' 'unsafe-inline'`;
			expect(policyErrors(policy({ [name]: value }), ASSETS)).toContain(
				`${name} allows 'unsafe-inline'`
			);
		}
	);

	it('wants style-src-attr', () => {
		expect(policyErrors(policy({ 'style-src-attr': '' }), ASSETS)).toEqual([
			`style-src-attr must be exactly 'unsafe-hashes' '${HASH}'`
		]);
	});

	it("wants 'unsafe-hashes', without which the hash is ignored", () => {
		expect(policyErrors(policy({ 'style-src-attr': `'${HASH}'` }), ASSETS)).toEqual([
			`style-src-attr must be exactly 'unsafe-hashes' '${HASH}'`
		]);
	});

	it('names the expected hash when SvelteKit changed the attribute', () => {
		const stale = policy({ 'style-src-attr': "'unsafe-hashes' 'sha256-old='" });
		expect(policyErrors(stale, ASSETS)).toEqual([
			`style-src-attr must be exactly 'unsafe-hashes' '${HASH}'`
		]);
	});

	it('refuses a second hash', () => {
		const wide = policy({ 'style-src-attr': `'unsafe-hashes' '${HASH}' 'sha256-other='` });
		expect(policyErrors(wide, ASSETS)).toHaveLength(1);
	});

	it('says so when the announcer is not in the build', () => {
		expect(policyErrors(policy(), ['const a = 1;'])).toEqual([
			"SvelteKit's announcer is not in the build: its style attribute cannot be checked"
		]);
	});
});

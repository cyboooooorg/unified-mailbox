// Fails unless the policy of build/index.html follows the rules of csp.mjs.
import { readdirSync, readFileSync } from 'node:fs';
import { join } from 'node:path';
import { policyErrors, readPolicy } from './csp.mjs';

const assets = readdirSync('build/_app', { recursive: true, encoding: 'utf8' })
	.filter((file) => file.endsWith('.js'))
	.map((file) => readFileSync(join('build/_app', file), 'utf8'));
const policy = readPolicy(readFileSync('build/index.html', 'utf8'));
const errors = policyErrors(policy, assets);

if (errors.length > 0) {
	console.error(`The policy of build/index.html is wrong: "${policy}"`);
	for (const error of errors) console.error(`- ${error}`);
	process.exit(1);
}

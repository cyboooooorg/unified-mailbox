import { createReadStream, existsSync, statSync } from 'node:fs';
import { createServer, type ServerResponse } from 'node:http';
import type { AddressInfo } from 'node:net';
import { extname, join, normalize } from 'node:path';
import type { components } from '../src/lib/api/schema';

type Schemas = components['schemas'];

const TYPES: Record<string, string> = {
	'.css': 'text/css',
	'.html': 'text/html; charset=utf-8',
	'.js': 'text/javascript',
	'.svg': 'image/svg+xml',
	'.woff2': 'font/woff2'
};

const health: Schemas['HealthDto'] = { status: 'ok', version: '0.0.0-test' };
const devices: Schemas['DeviceDto'][] = [
	{
		id: 1,
		name: 'Office computer',
		created_at: '2026-01-05T09:00:00Z',
		last_seen_at: '2026-01-06T08:30:00Z',
		current: true
	},
	{
		id: 2,
		name: 'Phone',
		created_at: '2026-01-05T09:10:00Z',
		last_seen_at: null,
		current: false
	}
];
const jobs: Schemas['JobDto'][] = [];
const language: Schemas['LanguageSettingDto'] = { language: null };
const pairing: Schemas['PairingResponse'] = { device_id: 1, token: 'invented-token' };

/** Invented answers, by method and path. */
const API: Record<string, unknown> = {
	'GET /api/v1/health': health,
	'GET /api/v1/devices': devices,
	'GET /api/v1/jobs': jobs,
	'GET /api/v1/settings/language': language,
	'PUT /api/v1/settings/language': language,
	'POST /api/v1/pairing': pairing
};

function json(response: ServerResponse, status: number, body: unknown): void {
	response.writeHead(status, { 'content-type': 'application/json' }).end(JSON.stringify(body));
}

/** Serves a built directory as the Rust server does, with a fake API. */
export async function serve(
	directory: string,
	options: { csp?: string } = {}
): Promise<{ url: string; close(): Promise<void> }> {
	if (!existsSync(join(directory, 'index.html'))) {
		throw new Error(`${directory} has no index.html: build it first`);
	}
	const server = createServer((request, response) => {
		const path = new URL(request.url ?? '/', 'http://localhost').pathname;
		if (path === '/api/v1/events') {
			// Stays open, as the server's stream does.
			response.writeHead(200, { 'content-type': 'text/event-stream' }).write(': open\n\n');
			return;
		}
		if (path.startsWith('/api/')) {
			const answer = API[`${request.method} ${path}`];
			if (answer === undefined) json(response, 404, { error: { code: 'not_found' } });
			else json(response, request.method === 'POST' ? 201 : 200, answer);
			return;
		}
		let file = join(directory, normalize(path));
		if (!existsSync(file) || statSync(file).isDirectory()) {
			if (extname(path) !== '') {
				response.writeHead(404).end();
				return;
			}
			file = join(directory, 'index.html');
		}
		response.writeHead(200, {
			'content-type': TYPES[extname(file)] ?? 'application/octet-stream',
			...(options.csp ? { 'content-security-policy': options.csp } : {})
		});
		createReadStream(file).pipe(response);
	});
	await new Promise<void>((resolve) => server.listen(0, '127.0.0.1', resolve));
	const { port } = server.address() as AddressInfo;
	return {
		url: `http://127.0.0.1:${port}`,
		close: () =>
			new Promise((resolve) => {
				server.close(() => resolve());
				server.closeAllConnections();
			})
	};
}

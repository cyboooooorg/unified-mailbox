import { beforeEach, expect, it, vi } from 'vitest';
import { render } from 'vitest-browser-svelte';
import type { components } from '../../lib/api/schema';
import type { EventStreamOptions, StreamState } from '../../lib/events/stream';
import { locale } from '../../lib/i18n/locale.svelte';
import { runThemeScript } from '../../lib/theme/script';
import Page from './+page.svelte';

type Schemas = components['schemas'];

const mocks = vi.hoisted(() => ({ connectEvents: vi.fn(), get: vi.fn(), put: vi.fn() }));
vi.mock('../../lib/api/app', () => ({ api: { GET: mocks.get, PUT: mocks.put } }));
vi.mock('../../lib/events/stream', () => ({ connectEvents: mocks.connectEvents }));

const health: Schemas['HealthDto'] = { status: 'ok', version: '1.2.3' };
const devices: Schemas['DeviceDto'][] = [
	{ id: 1, name: 'Phone', created_at: '2026-01-05T09:00:00Z', last_seen_at: null, current: false },
	{ id: 2, name: 'Tablet', created_at: '2026-01-05T09:00:00Z', last_seen_at: null, current: true }
];

/** Invented answers; a path that is missing cannot be reached. */
let answers: Record<string, unknown>;

beforeEach(async () => {
	answers = {
		'/api/v1/health': health,
		'/api/v1/devices': devices,
		'/api/v1/jobs': [],
		'/api/v1/settings/language': { language: 'en' }
	};
	mocks.connectEvents.mockReset().mockResolvedValue(undefined);
	mocks.get
		.mockReset()
		.mockImplementation((path: string) =>
			path in answers
				? Promise.resolve({ data: answers[path] })
				: Promise.reject(new TypeError('Failed to fetch'))
		);
	localStorage.clear();
	await runThemeScript();
	locale.set('en');
});

/** Opens the page and connects its stream, which loads every part. */
async function connected() {
	const screen = await render(Page);
	const [options] = mocks.connectEvents.mock.calls[0] as [EventStreamOptions];
	options.onConnect();
	return screen;
}

it('shows that it is connecting before the stream says anything', async () => {
	const screen = await render(Page);
	await expect.element(screen.getByText('Connecting…')).toBeVisible();
});

it('closes the stream when the page goes away', async () => {
	const screen = await render(Page);
	const [options] = mocks.connectEvents.mock.calls[0] as [EventStreamOptions];
	expect(options.signal.aborted).toBe(false);
	await screen.unmount();
	expect(options.signal.aborted).toBe(true);
});

it.each<[StreamState, string]>([
	['connecting', 'Connecting…'],
	['connected', 'Connected'],
	['reconnecting', 'Reconnecting…'],
	['stopped', 'Disconnected']
])('labels the stream state "%s"', async (state, label) => {
	const screen = await render(Page);
	const [options] = mocks.connectEvents.mock.calls[0] as [EventStreamOptions];
	// Leaves the initial state first, so that "connecting" is tested too.
	options.onState?.(state === 'stopped' ? 'connected' : 'stopped');
	options.onState?.(state);
	await expect.element(screen.getByText(label)).toBeVisible();
});

it('marks the device that is used, and only that one', async () => {
	const screen = await connected();
	const devices = screen.getByRole('region', { name: 'Devices' });
	const device = (name: string) => devices.getByRole('listitem').filter({ hasText: name });
	await expect.element(device('Tablet')).toMatchTextContent(/This device/);
	await expect.element(device('Phone')).not.toMatchTextContent(/This device/);
});

it('shows what it could load when a part fails', async () => {
	delete answers['/api/v1/devices'];
	const screen = await connected();
	const part = (name: string) => screen.getByRole('region', { name });
	await expect.element(part('Devices').getByText('Server unreachable')).toBeVisible();
	await expect.element(part('System status').getByText('No running job.')).toBeVisible();
	await expect
		.element(part('System status').getByText('Status: Operational, version 1.2.3'))
		.toBeVisible();
});

it('shows a running job, and how many of its mails failed', async () => {
	answers['/api/v1/jobs'] = [
		{ id: 7, kind: 'invented', status: 'running', done: 1200, total: 3000, failed: 2 }
	];
	const screen = await connected();
	await expect.element(screen.getByText('invented: 1,200 of 3,000 (2 failed)')).toBeVisible();
});

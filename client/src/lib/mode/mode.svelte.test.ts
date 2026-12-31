import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { locale } from '../i18n/locale.svelte';
import { mode } from './mode.svelte';

const mocks = vi.hoisted(() => ({
	get: vi.fn(),
	put: vi.fn(),
	listeners: new Set<{ onConnect(): void; onEvent(event: unknown): void }>()
}));
vi.mock('../api/app', () => ({ api: { GET: mocks.get, PUT: mocks.put } }));
vi.mock('../events/hub.svelte', () => ({
	events: {
		subscribe(listener: { onConnect(): void; onEvent(event: unknown): void }) {
			mocks.listeners.add(listener);
			return () => mocks.listeners.delete(listener);
		}
	}
}));

/** What the server answers; `null` when it fails. */
let server: string | null;
let stop: () => void;
const tell = (type: string) => mocks.listeners.forEach((one) => one.onEvent({ type }));
const pause = () => new Promise((done) => setTimeout(done, 50));

beforeEach(async () => {
	locale.set('en');
	server = 'dry_run';
	mocks.get
		.mockReset()
		.mockImplementation(() =>
			Promise.resolve({ data: server === null ? undefined : { mode: server } })
		);
	mocks.put.mockReset().mockImplementation((_, { body }: { body: { mode: string } }) => {
		server = body.mode;
		return Promise.resolve({ data: { mode: server } });
	});
	stop = mode.start();
	await vi.waitFor(() => expect(mode.current).toBe('dry_run'));
});
afterEach(() => stop());

it.each([
	['settings_changed', () => tell('settings_changed'), 'active'],
	['a new connection', () => mocks.listeners.forEach((one) => one.onConnect()), 'active'],
	['another event', () => tell('mails_changed'), 'dry_run']
])('after %s, says what it should', async (_, happen, expected) => {
	server = 'active';
	happen();
	await pause();
	expect(mode.current).toBe(expected);
});

it('keeps the last known mode when a read fails', async () => {
	server = null;
	tell('settings_changed');
	await vi.waitFor(() => expect(mode.failed).toBe(true));
	expect(mode.current).toBe('dry_run');
	server = 'active';
	tell('settings_changed');
	await vi.waitFor(() => expect(mode.failed).toBe(false));
	expect(mode.current).toBe('active');
});

it('confirms to go active, and only then', async () => {
	expect(await mode.choose('active')).toBeNull();
	expect(mode.current).toBe('active');
	expect(await mode.choose('dry_run')).toBeNull();
	expect(mode.current).toBe('dry_run');
	expect(mocks.put.mock.calls).toEqual([
		['/api/v1/settings/mode', { body: { mode: 'active', confirm: true } }],
		['/api/v1/settings/mode', { body: { mode: 'dry_run' } }]
	]);
});

it.each([
	[
		'refused',
		() => Promise.resolve({ error: { error: { code: 'confirmation_required' } } }),
		'Confirm to go on.'
	],
	[
		'lost',
		() => Promise.reject(new TypeError('Failed to fetch')),
		'Something went wrong. Try again.'
	]
])('keeps the mode when the change is %s, and says why', async (_, answer, message) => {
	mocks.put.mockImplementation(answer);
	expect(await mode.choose('active')).toBe(message);
	expect(mode.current).toBe('dry_run');
});

it('stays on the mode just stored when the read that follows fails', async () => {
	mocks.put.mockImplementation(() => {
		server = null;
		return Promise.resolve({ data: { mode: 'active' } });
	});
	await mode.choose('active');
	await vi.waitFor(() => expect(mode.failed).toBe(true));
	expect(mode.current).toBe('active');
});

it('drops the answer of a read asked before the change', async () => {
	let late: (value: unknown) => void = () => {};
	mocks.get.mockImplementationOnce(() => new Promise((done) => (late = done)));
	tell('settings_changed');
	await mode.choose('active');
	late({ data: { mode: 'dry_run' } });
	await pause();
	expect(mode.current).toBe('active');
});

it('forgets the mode once the browser is unpaired, a change on its way included', async () => {
	server = null;
	tell('settings_changed');
	await vi.waitFor(() => expect(mode.failed).toBe(true));
	let late: (value: unknown) => void = () => {};
	mocks.put.mockImplementationOnce(() => new Promise((done) => (late = done)));
	const change = mode.choose('active');
	stop();
	expect(mode.failed).toBe(false);
	late({ data: { mode: 'active' } });
	await change;
	expect(mode.current).toBeNull();
});

it('forgets the mode once the browser is unpaired, late answers included', async () => {
	let late: (value: unknown) => void = () => {};
	mocks.get.mockImplementationOnce(() => new Promise((done) => (late = done)));
	tell('settings_changed');
	stop();
	expect(mode.current).toBeNull();
	expect(mocks.listeners.size).toBe(0);
	late({ data: { mode: 'dry_run' } });
	await pause();
	expect(mode.current).toBeNull();
});

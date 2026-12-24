import { beforeEach, expect, it, vi } from 'vitest';
import { render } from 'vitest-browser-svelte';
import type { EventStreamOptions, StreamState } from '../lib/events/stream';
import { locale } from '../lib/i18n/locale.svelte';
import Page from './+page.svelte';

const mocks = vi.hoisted(() => ({ connectEvents: vi.fn() }));
vi.mock('../lib/events/stream', () => ({ connectEvents: mocks.connectEvents }));

beforeEach(() => {
	mocks.connectEvents.mockReset().mockResolvedValue(undefined);
	locale.set('en');
});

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

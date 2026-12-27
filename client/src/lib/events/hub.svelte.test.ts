import { expect, it, vi } from 'vitest';
import { createEventHub } from './hub.svelte';
import type { EventStreamOptions } from './stream';

const session = {
	tokens: { get: () => 'invented-token', set: () => {}, clear: () => {} },
	onUnauthorized: () => {}
};

function setup() {
	const streams: EventStreamOptions[] = [];
	const hub = createEventHub((options) => {
		streams.push(options);
		return Promise.resolve();
	});
	return { hub, streams };
}

it('gives every screen what one stream says, until it leaves', () => {
	const { hub, streams } = setup();
	hub.start(session);
	const one = { onConnect: vi.fn(), onEvent: vi.fn() };
	const two = { onConnect: vi.fn(), onEvent: vi.fn() };
	hub.subscribe(one);
	const leave = hub.subscribe(two);
	streams[0].onConnect();
	leave();
	streams[0].onEvent({ type: 'mails_changed' });
	expect(streams).toHaveLength(1);
	expect(one.onConnect).toHaveBeenCalledTimes(1);
	expect(one.onEvent.mock.calls).toEqual([[{ type: 'mails_changed' }]]);
	expect(two.onConnect).toHaveBeenCalledTimes(1);
	expect(two.onEvent).not.toHaveBeenCalled();
});

it('goes on when a screen throws', () => {
	const { hub, streams } = setup();
	const logged = vi.spyOn(console, 'error').mockImplementation(() => {});
	hub.start(session);
	const onConnect = vi.fn();
	hub.subscribe({
		onConnect: () => {
			throw new Error('invented');
		},
		onEvent: () => {}
	});
	hub.subscribe({ onConnect, onEvent: () => {} });
	streams[0].onConnect();
	expect(onConnect).toHaveBeenCalled();
	expect(logged).toHaveBeenCalled();
	logged.mockRestore();
});

it('closes its stream, and ignores what it says last', () => {
	const { hub, streams } = setup();
	const close = hub.start(session);
	streams[0].onState?.('connected');
	expect(hub.state).toBe('connected');
	close();
	expect(streams[0].signal.aborted).toBe(true);
	hub.start(session);
	streams[0].onState?.('stopped');
	expect(hub.state).toBe('connecting');
});

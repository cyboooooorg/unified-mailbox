import { describe, expect, it, vi } from 'vitest';
import { createStatusHandlers } from './handlers';
import type { components } from '../api/schema';

const job: components['schemas']['JobDto'] = {
	id: 1,
	kind: 'k',
	status: 'running',
	done: 0,
	failed: 0,
	total: null,
	error: null,
	created_at: '2026-01-01T00:00:00Z',
	finished_at: null
};

function setup() {
	const deps = {
		loadHealth: vi.fn(() => Promise.resolve()),
		deviceSync: { load: vi.fn(() => Promise.resolve()), changed: vi.fn() },
		accountSync: { load: vi.fn(() => Promise.resolve()), changed: vi.fn() },
		syncSync: { load: vi.fn(() => Promise.resolve()), changed: vi.fn() },
		tagSync: { load: vi.fn(() => Promise.resolve()), changed: vi.fn() },
		removals: { apply: vi.fn(), refresh: vi.fn() },
		resync: { apply: vi.fn(), refresh: vi.fn() },
		jobSync: { load: vi.fn(() => Promise.resolve()), apply: vi.fn() },
		languageSync: { sync: vi.fn(() => Promise.resolve()) }
	};
	return { deps, handlers: createStatusHandlers(deps) };
}

describe('status handlers', () => {
	it('connect_reloads_everything_and_syncs_the_language', () => {
		const { deps, handlers } = setup();
		handlers.onConnect();
		expect(deps.loadHealth).toHaveBeenCalledOnce();
		expect(deps.deviceSync.load).toHaveBeenCalledOnce();
		expect(deps.accountSync.load).toHaveBeenCalledOnce();
		expect(deps.tagSync.load).toHaveBeenCalledOnce();
		expect(deps.syncSync.load).toHaveBeenCalledOnce();
		expect(deps.removals.refresh).toHaveBeenCalledOnce();
		expect(deps.resync.refresh).toHaveBeenCalledOnce();
		expect(deps.jobSync.load).toHaveBeenCalledOnce();
		expect(deps.languageSync.sync).toHaveBeenCalledOnce();
	});

	it('settings_changed_syncs_the_language', () => {
		const { deps, handlers } = setup();
		handlers.onEvent({ type: 'settings_changed' });
		expect(deps.languageSync.sync).toHaveBeenCalledOnce();
		expect(deps.jobSync.apply).not.toHaveBeenCalled();
	});

	it('job_event_applies_the_job', () => {
		const { deps, handlers } = setup();
		handlers.onEvent({ type: 'job', job });
		expect(deps.jobSync.apply).toHaveBeenCalledExactlyOnceWith(job);
		expect(deps.removals.apply).toHaveBeenCalledExactlyOnceWith(job);
		expect(deps.resync.apply).toHaveBeenCalledExactlyOnceWith(job);
		expect(deps.accountSync.changed).not.toHaveBeenCalled();
		expect(deps.languageSync.sync).not.toHaveBeenCalled();
	});

	// It changes `prune`, and no other event says so.
	it.each(['succeeded', 'failed', 'interrupted'] as const)(
		'a_resync_that_%s_reloads_the_accounts',
		(status) => {
			const { deps, handlers } = setup();
			handlers.onEvent({ type: 'job', job: { ...job, kind: 'resync' } });
			expect(deps.accountSync.changed).not.toHaveBeenCalled();
			handlers.onEvent({ type: 'job', job: { ...job, status } });
			expect(deps.accountSync.changed).not.toHaveBeenCalled();
			handlers.onEvent({ type: 'job', job: { ...job, kind: 'resync', status } });
			expect(deps.accountSync.changed).toHaveBeenCalledOnce();
		}
	);

	it('only_sync_changed_reloads_the_sync', () => {
		const { deps, handlers } = setup();
		handlers.onEvent({ type: 'accounts_changed' });
		expect(deps.syncSync.changed).not.toHaveBeenCalled();
		handlers.onEvent({ type: 'sync_changed' });
		expect(deps.syncSync.changed).toHaveBeenCalledOnce();
	});

	it('device_paired_reloads_devices', () => {
		const { deps, handlers } = setup();
		handlers.onEvent({ type: 'device_paired', device_id: 7 });
		expect(deps.deviceSync.changed).toHaveBeenCalledOnce();
	});

	it('device_revoked_reloads_devices', () => {
		const { deps, handlers } = setup();
		handlers.onEvent({ type: 'device_revoked', device_id: 7 });
		expect(deps.deviceSync.changed).toHaveBeenCalledOnce();
	});

	// The last sync changes without an `accounts_changed`.
	it.each(['accounts_changed', 'sync_changed'] as const)('%s_reloads_accounts', (type) => {
		const { deps, handlers } = setup();
		handlers.onEvent({ type });
		expect(deps.accountSync.changed).toHaveBeenCalledOnce();
		expect(deps.deviceSync.changed).not.toHaveBeenCalled();
	});

	it('tags_changed_reloads_the_tags', () => {
		const { deps, handlers } = setup();
		handlers.onEvent({ type: 'tags_changed' });
		expect(deps.tagSync.changed).toHaveBeenCalledOnce();
		expect(deps.accountSync.changed).not.toHaveBeenCalled();
	});

	it('resync_does_not_reload_again', () => {
		const { deps, handlers } = setup();
		handlers.onEvent({ type: 'resync' });
		expect(deps.loadHealth).not.toHaveBeenCalled();
		expect(deps.languageSync.sync).not.toHaveBeenCalled();
	});
});

import type { components } from '../api/schema';
import { RESYNC_KIND } from '../sync/resync';

type EventDto = components['schemas']['EventDto'];
type Job = components['schemas']['JobDto'];

export interface StatusHandlerDeps {
	loadHealth(): Promise<void>;
	deviceSync: { load(): Promise<unknown>; changed(): void };
	accountSync: { load(): Promise<unknown>; changed(): void };
	syncSync: { load(): Promise<unknown>; changed(): void };
	tagSync: { load(): Promise<unknown>; changed(): void };
	removals: { apply(job: Job): void; refresh(): unknown };
	resync: { apply(job: Job): void; refresh(): unknown };
	jobSync: { load(): Promise<unknown>; apply(job: Job): void };
	languageSync: { sync(): Promise<void> };
}

/** What the status page does when the event stream connects and when an event arrives. */
export function createStatusHandlers(deps: StatusHandlerDeps) {
	return {
		/** Every (re)connect, `resync` included: reload everything. */
		onConnect: (): void => {
			void deps.loadHealth();
			void deps.deviceSync.load();
			void deps.accountSync.load();
			void deps.syncSync.load();
			void deps.tagSync.load();
			void deps.jobSync.load();
			void deps.removals.refresh();
			void deps.resync.refresh();
			void deps.languageSync.sync();
		},
		onEvent: (event: EventDto): void => {
			if (event.type === 'job') {
				deps.removals.apply(event.job);
				deps.resync.apply(event.job);
				deps.jobSync.apply(event.job);
				// It changes `prune`, which has no event of its own.
				if (event.job.kind === RESYNC_KIND && event.job.status !== 'running') {
					deps.accountSync.changed();
				}
			} else if (event.type === 'device_paired' || event.type === 'device_revoked')
				deps.deviceSync.changed();
			// The last sync of an account changes without an `accounts_changed`.
			else if (event.type === 'accounts_changed' || event.type === 'sync_changed') {
				deps.accountSync.changed();
				if (event.type === 'sync_changed') deps.syncSync.changed();
			} else if (event.type === 'tags_changed') deps.tagSync.changed();
			else if (event.type === 'settings_changed') void deps.languageSync.sync();
			// `resync` already reloaded: the reader called `onConnect`.
		}
	};
}

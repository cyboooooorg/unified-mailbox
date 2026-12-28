/* eslint-disable svelte/prefer-svelte-reactivity -- the dates are replaced, never changed */
import { onMount } from 'svelte';
import { events } from '../events/hub.svelte';
import { grouped } from './grouped';
import { createReloadSync, type Loaded } from './sync';

/** A request has no end of its own: after this, the load failed. */
const LOAD_MS = 15_000;
/** Longer than a reconnection takes when the server is there. */
const LOST_MS = 5000;

/**
 * What a screen loads whole, and keeps right: loaded again on the events named, on a new
 * connection, on the return to the page and when the day changes. Called while a component
 * starts, for as long as it lives.
 */
export function createLiveScreen<T extends { at: Date }>(
	load: (at: Date) => Promise<T | null>,
	changes: string[]
) {
	let loaded = $state.raw<Loaded<T>>({ data: null, failed: false });
	/** The minutes pass: a pause ends, "today" becomes yesterday. */
	let now = $state(new Date());
	// Without the stream nobody says that a mail arrived: what is shown may be old.
	let lost = $state(false);

	const sync = createReloadSync(
		async () => {
			let timer: ReturnType<typeof setTimeout> | undefined;
			const late = new Promise<null>((done) => (timer = setTimeout(() => done(null), LOAD_MS)));
			try {
				return await Promise.race([load(new Date()), late]);
			} finally {
				clearTimeout(timer);
			}
		},
		(state) => {
			loaded = state;
			now = new Date();
		}
	);

	$effect(() => {
		if (events.state === 'connected') {
			lost = false;
			return;
		}
		const timer = setTimeout(() => (lost = true), LOST_MS);
		return () => clearTimeout(timer);
	});

	onMount(() => {
		const group = grouped(() => sync.changed());
		void sync.load();
		const leave = events.subscribe({
			onConnect: group.soon,
			onEvent: ({ type }) => {
				if (changes.includes(type)) group.soon();
			}
		});
		// The day changes, and "since yesterday" with it. A sleeping device wakes up late: the
		// day is looked at every minute rather than waited for.
		const clock = setInterval(() => {
			now = new Date();
			if (loaded.data && loaded.data.at.toDateString() !== now.toDateString()) sync.changed();
		}, 60_000);
		const shown = () => {
			if (document.visibilityState === 'visible') sync.changed();
		};
		document.addEventListener('visibilitychange', shown);
		return () => {
			document.removeEventListener('visibilitychange', shown);
			clearInterval(clock);
			group.stop();
			leave();
		};
	});

	return {
		get data() {
			return loaded.data;
		},
		/** `data` may be old, or is missing: a load failed, or the server is out of reach. */
		get failed() {
			return loaded.failed || (lost && loaded.data !== null);
		},
		get now() {
			return now;
		},
		retry: () => void sync.load()
	};
}

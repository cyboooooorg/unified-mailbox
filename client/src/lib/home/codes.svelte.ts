/* eslint-disable svelte/prefer-svelte-reactivity -- the sets are replaced, never changed */
/** The one-time codes just received: loaded apart from Home, gone at their end. */
import { onMount } from 'svelte';
import type { api } from '../api/app';
import { events } from '../events/hub.svelte';
import { grouped } from '../status/grouped';
import { createReloadSync, inTime } from '../status/sync';

/** The server reads the mailboxes more often for 90 seconds after each call. */
const WATCH_MS = 60_000;

export interface Code {
	/** The same from one load to the next, unlike the mail, which comes later. */
	key: string;
	code: string;
	sender: string | null;
	senderName: string | null;
	receivedAt: string;
	mail: number | null;
	/** On the clock of this device. */
	until: number;
}

async function loadCodes(client: typeof api): Promise<Code[] | null> {
	const { data, response } = await client.GET('/api/v1/codes');
	if (!data) return null;
	// This clock may be far from the server's: the server says for how long a code shows.
	const now = Date.now();
	const sent = Date.parse(response.headers.get('date') ?? '');
	const ahead = Number.isNaN(sent) ? 0 : now - sent;
	const codes = data.items.map((one) => ({
		key: JSON.stringify([one.account_id, one.received_at, one.sender, one.code]),
		code: one.code,
		sender: one.sender,
		senderName: one.sender_name,
		receivedAt: one.received_at,
		mail: one.mail_id,
		until: Date.parse(one.expires_at) + ahead
	}));
	// A site may send the same mail twice in a second.
	return codes.filter(({ key }, at) => codes.findIndex((one) => one.key === key) === at);
}

/** Called while a component starts, for as long as it lives. */
export function createCodes(client: typeof api) {
	let loaded = $state.raw<Code[]>([]);
	let now = $state(Date.now());
	/** Those of the first load; `null` before it. */
	let known: ReadonlySet<string> | null = null;
	let arrived = $state.raw<ReadonlySet<string>>(new Set());

	const live = $derived(loaded.filter(({ until }) => until > now));

	const sync = createReloadSync(
		() => inTime(loadCodes(client)),
		({ data, failed }) => {
			if (!data || failed) return;
			const before = known;
			const added = data.filter(({ key }) => before && !before.has(key)).map(({ key }) => key);
			known = new Set([...(before ?? []), ...data.map(({ key }) => key)]);
			if (added.length > 0) arrived = new Set(added);
			now = Date.now();
			loaded = data;
		}
	);

	$effect(() => {
		if (live.length === 0) return;
		const next = Math.min(...live.map(({ until }) => until));
		// A timer may fire a little before the clock is there.
		const timer = setTimeout(() => (now = Math.max(Date.now(), next)), next - Date.now());
		return () => clearTimeout(timer);
	});

	onMount(() => {
		const group = grouped(() => sync.changed());
		const watch = () => {
			// The next minute tries again.
			void Promise.resolve(client.POST('/api/v1/sync/watch')).catch(() => {});
		};
		const visible = () => document.visibilityState === 'visible';
		const leave = events.subscribe({
			onConnect: () => sync.changed(),
			onEvent: ({ type }) => {
				if (type === 'codes_changed') sync.changed();
				// A mail stored, thrown away or taken for spam, an account removed.
				else if (type === 'mails_changed' || type === 'accounts_changed') group.soon();
			}
		});
		void sync.load();
		if (visible()) watch();
		let minute = setInterval(tick, WATCH_MS);
		function tick() {
			if (!visible()) return;
			watch();
			if (sync.state().failed) sync.changed();
		}
		const shown = () => {
			if (!visible()) return;
			// Timers sleep in a hidden tab.
			now = Date.now();
			sync.changed();
			watch();
			clearInterval(minute);
			minute = setInterval(tick, WATCH_MS);
		};
		document.addEventListener('visibilitychange', shown);
		return () => {
			document.removeEventListener('visibilitychange', shown);
			clearInterval(minute);
			group.stop();
			leave();
		};
	});

	return {
		get live() {
			return live;
		},
		/** The last ones that came while the screen was open, if they are still there. */
		get arrived() {
			return live.filter(({ key }) => arrived.has(key));
		}
	};
}

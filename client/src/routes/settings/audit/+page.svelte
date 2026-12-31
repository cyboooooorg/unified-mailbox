<!-- The audit log: who changed what, by day. The address holds the filters. -->
<script lang="ts">
	import { onMount, tick, untrack } from 'svelte';
	import ChevronLeft from '@lucide/svelte/icons/chevron-left';
	import { goto } from '$app/navigation';
	import { page } from '$app/state';
	import { m } from '#lib/paraglide/messages.js';
	import { api } from '../../../lib/api/app';
	import type { components } from '../../../lib/api/schema';
	import {
		cleared,
		filtersSet,
		isNarrowed,
		parseAudit,
		QUERY_CHARS,
		RESOURCES,
		toQuery,
		toSearch,
		WHO,
		type AuditFilters,
		type Resource,
		type Who
	} from '../../../lib/audit/address';
	import AuditRow from '../../../lib/audit/AuditRow.svelte';
	import { byDay, type Day } from '../../../lib/audit/days';
	import { createAuditLog } from '../../../lib/audit/log.svelte';
	import { events } from '../../../lib/events/hub.svelte';
	import { formatDate, formatNumber } from '../../../lib/i18n/format';
	import { locale } from '../../../lib/i18n/locale.svelte';
	import { typedDay } from '../../../lib/inbox/filters';
	import PageTitle from '../../../lib/nav/PageTitle.svelte';
	import { grouped } from '../../../lib/status/grouped';
	import { createReloadSync, type Loaded } from '../../../lib/status/sync';
	import { Button, ErrorMessage, Panel, RadioGroup, Select, TextField } from '../../../lib/ui';

	type Schemas = components['schemas'];

	/** How long after the last letter the search is asked for, in ms. */
	const TYPING_MS = 300;

	const log = createAuditLog(
		async (query) => (await api.GET('/api/v1/audit', { params: { query } })).data ?? null
	);

	// What the sentences name: without them, the codes and the ids show.
	let tags = $state.raw<Loaded<Schemas['TagDto'][]>>({ data: null, failed: false });
	let accounts = $state.raw<Loaded<Schemas['AccountsDto']>>({ data: null, failed: false });
	const tagSync = createReloadSync(
		async () => (await api.GET('/api/v1/tags')).data ?? null,
		(state) => (tags = state)
	);
	const accountSync = createReloadSync(
		async () => (await api.GET('/api/v1/accounts')).data ?? null,
		(state) => (accounts = state)
	);
	const known = $derived({ tags: tags.data ?? [], accounts: accounts.data?.accounts ?? [] });

	const filters = $derived(parseAudit(new URLSearchParams(page.url.search)));
	const search = $derived(toSearch(filters));

	// By the text of the filters: an address that changes nothing reloads nothing.
	$effect(() => {
		const query = toQuery(parseAudit(new URLSearchParams(search)));
		untrack(() => void log.open(query));
	});

	// The field follows the address, but not what it has itself written there: more may
	// have been typed since.
	let typed = $state('');
	let written: string | null = null;
	let typing: ReturnType<typeof setTimeout> | undefined;
	$effect(() => {
		const { q } = filters;
		if (q !== written) typed = written = q;
	});

	function write(next: AuditFilters): void {
		// A fixed app path: there is nothing to resolve against a base.
		// eslint-disable-next-line svelte/no-navigation-without-resolve
		void goto(`/settings/audit${toSearch(next)}`, { reset: false, replace: true });
	}
	const set = (change: Partial<AuditFilters>) => write({ ...filters, ...change });

	function searchNow(): void {
		clearTimeout(typing);
		written = typed.trim();
		if (written !== filters.q) set({ q: written });
	}
	function searchSoon(): void {
		clearTimeout(typing);
		typing = setTimeout(searchNow, TYPING_MS);
	}
	function clear(): void {
		clearTimeout(typing);
		typed = written = '';
		write(cleared(filters));
	}

	function setDay(end: 'from' | 'to', input: HTMLInputElement, left: boolean): void {
		const days = typedDay(filters, end, input.value, left);
		if (days === 'same' || days === 'wait') return;
		if (days === 'revert') input.value = filters[end] ?? '';
		else set(days);
	}

	const whoNames: Record<Who, () => string> = {
		you: () => m.audit_who_you(),
		claude: () => m.audit_who_claude(),
		mailboxes: () => m.audit_who_mailboxes(),
		server: () => m.audit_who_server(),
		all: () => m.audit_who_all()
	};
	const resourceNames: Record<Resource, () => string> = {
		mail: () => m.audit_resource_mail(),
		tag: () => m.audit_resource_tag(),
		account: () => m.audit_resource_account(),
		device: () => m.audit_resource_device(),
		pairing_code: () => m.audit_resource_pairing_code(),
		trusted_sender: () => m.audit_resource_trusted_sender(),
		setting: () => m.audit_resource_setting(),
		audit: () => m.audit_resource_audit()
	};
	const accountOptions = $derived.by(() => {
		const options = known.accounts.map(({ id, email }) => ({ value: String(id), label: email }));
		// The address may name an account that is gone.
		const chosen = filters.account;
		if (chosen !== null && !known.accounts.some(({ id }) => id === chosen)) {
			options.push({ value: String(chosen), label: `${m.filters_account()} ${chosen}` });
		}
		return [{ value: '', label: m.audit_account_any() }, ...options];
	});
	const filtersLabel = $derived(
		filtersSet(filters) === 0
			? m.filters_title()
			: m.audit_filters_set({ count: formatNumber(filtersSet(filters), locale.current) })
	);

	let filtering = $state(false);

	/** The minutes pass: "today" becomes "yesterday". */
	let now = $state(new Date());
	const days = $derived(byDay(log.items, now));
	$effect(() => {
		// An entry read just after midnight is of a day the clock has not seen.
		if (log.items.length > 0) now = new Date();
	});
	const heading = ({ named, at }: Day) =>
		named === 'today'
			? m.period_today()
			: named === 'yesterday'
				? m.audit_yesterday()
				: formatDate(at, locale.current);

	/** After the last page the button is gone: the focus goes to the first entry it brought. */
	async function showMore({ currentTarget }: MouseEvent): Promise<void> {
		const last = log.items.at(-1)?.id;
		await log.more();
		if (log.hasMore || log.moreFailed || !log.items.some(({ id }) => id === last)) return;
		// Unless the user took the focus elsewhere meanwhile.
		const held = document.activeElement;
		if (held !== currentTarget && held !== document.body) return;
		const first = log.items.find(({ id }) => id < last!);
		if (!first) return;
		await tick();
		const row = document.querySelector<HTMLElement>(`[data-entry="${first.id}"]`);
		(row?.querySelector('button') ?? row)?.focus();
	}

	const empty = $derived(log.loaded && log.items.length === 0);
	const status = $derived(
		log.loading
			? m.status_loading()
			: !log.loaded
				? ''
				: empty
					? isNarrowed(filters)
						? m.audit_no_match()
						: m.audit_nothing()
					: m.audit_shown({
							count: log.items.length,
							countText: formatNumber(log.items.length, locale.current)
						})
	);

	onMount(() => {
		void tagSync.load();
		void accountSync.load();
		// No event says that the log grew: any of them may mean it.
		const newest = grouped(() => void log.refresh());
		const leave = events.subscribe({
			onConnect: () => {
				void tagSync.load();
				void accountSync.load();
				newest.soon();
			},
			onEvent: ({ type }) => {
				if (type === 'tags_changed') tagSync.changed();
				if (type === 'accounts_changed') accountSync.changed();
				newest.soon();
			}
		});
		const clock = setInterval(() => (now = new Date()), 60_000);
		const shown = () => {
			if (document.visibilityState !== 'visible') return;
			now = new Date();
			newest.soon();
		};
		document.addEventListener('visibilitychange', shown);
		return () => {
			document.removeEventListener('visibilitychange', shown);
			clearInterval(clock);
			clearTimeout(typing);
			newest.stop();
			leave();
		};
	});
</script>

<PageTitle title={m.audit_title()} />

<main>
	<!-- A fixed app path: there is nothing to resolve against a base. -->
	<!-- eslint-disable-next-line svelte/no-navigation-without-resolve -->
	<a href="/settings"><ChevronLeft size={19} aria-hidden="true" />{m.settings_title()}</a>
	<h1>{m.audit_title()}</h1>

	<div class="bar">
		<form
			role="search"
			onsubmit={(event) => {
				event.preventDefault();
				searchNow();
			}}
		>
			<TextField
				type="search"
				label={m.audit_search()}
				hideLabel
				placeholder={m.audit_search_hint()}
				maxlength={QUERY_CHARS}
				autocomplete="off"
				enterkeyhint="search"
				bind:value={typed}
				oninput={searchSoon}
			/>
		</form>
		<Panel label={filtersLabel} bind:open={filtering}>
			<div class="filters">
				<Select
					label={m.audit_resource()}
					value={filters.resource ?? ''}
					options={[
						{ value: '' as const, label: m.audit_resource_any() },
						...RESOURCES.map((value) => ({ value, label: resourceNames[value]() }))
					]}
					onchange={(value: Resource | '') => set({ resource: value || null })}
				/>
				<!-- With one account, the choice changes nothing. -->
				{#if known.accounts.length > 1 || filters.account !== null}
					<Select
						label={m.filters_account()}
						value={String(filters.account ?? '')}
						options={accountOptions}
						onchange={(value: string) => set({ account: value ? Number(value) : null })}
					/>
				{/if}
				<div class="days">
					<TextField
						label={m.period_from()}
						type="date"
						value={filters.from ?? ''}
						max={filters.to ?? undefined}
						onchange={(event: Event & { currentTarget: HTMLInputElement }) =>
							setDay('from', event.currentTarget, false)}
						onblur={(event: Event & { currentTarget: HTMLInputElement }) =>
							setDay('from', event.currentTarget, true)}
					/>
					<TextField
						label={m.period_to()}
						type="date"
						value={filters.to ?? ''}
						min={filters.from ?? undefined}
						onchange={(event: Event & { currentTarget: HTMLInputElement }) =>
							setDay('to', event.currentTarget, false)}
						onblur={(event: Event & { currentTarget: HTMLInputElement }) =>
							setDay('to', event.currentTarget, true)}
					/>
				</div>
				<Button variant="primary" onclick={() => (filtering = false)}>{m.filters_close()}</Button>
			</div>
		</Panel>
	</div>

	<div class="who">
		<RadioGroup
			label={m.audit_who()}
			value={filters.who}
			options={WHO.map((value) => ({ value, label: whoNames[value]() }))}
			onchange={(who: Who) => set({ who })}
		/>
	</div>

	<!-- Always there, so that a screen reader hears what changes in it. -->
	<p role="status" class:unseen={!log.loading && !empty}>{status}</p>
	{#if empty && isNarrowed(filters)}
		<Button onclick={clear}>{m.audit_clear()}</Button>
	{/if}
	{#if log.failed}
		<div class="failure">
			<ErrorMessage>{m.audit_failed()}</ErrorMessage>
			<Button onclick={() => void log.retry()}>{m.audit_try_again()}</Button>
		</div>
	{/if}

	{#each days as day (day.key)}
		<section>
			<h2>{heading(day)}</h2>
			<ul>
				{#each day.entries as entry (entry.id)}
					<AuditRow {entry} {known} />
				{/each}
			</ul>
		</section>
	{/each}

	{#if log.moreFailed}
		<div class="failure">
			<ErrorMessage>{m.audit_more_failed()}</ErrorMessage>
		</div>
	{/if}
	<!-- One button whatever happens, so that it keeps the focus. Never disabled, which would
	drop it: a second press while loading does nothing. -->
	{#if log.hasMore}
		<div class="more">
			<Button aria-disabled={log.loadingMore} onclick={showMore}>
				{log.loadingMore
					? m.inbox_loading_more()
					: log.moreFailed
						? m.audit_try_again()
						: m.audit_more()}
			</Button>
		</div>
	{/if}
</main>

<style>
	main {
		width: 100%;
		max-width: 40rem;
		margin: 0 auto;
		padding: 1rem 1.125rem 1.75rem;
	}
	a {
		display: inline-flex;
		align-items: center;
		gap: 0.25rem;
		min-height: 2.75rem;
		color: inherit;
		text-underline-offset: 0.2em;
	}
	h1 {
		margin-bottom: 1rem;
	}
	.bar {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: 0.75rem;
	}
	form {
		flex: 1 1 12rem;
		min-width: 0;
	}
	.filters {
		display: grid;
		gap: 1rem;
		padding-block: 0.75rem 1rem;
	}
	@media (min-width: 600px) {
		.filters {
			width: 18rem;
			max-width: 100%;
		}
	}
	.days {
		display: grid;
		grid-template-columns: repeat(auto-fit, minmax(min(100%, 8rem), 1fr));
		gap: 0.75rem;
	}
	.who {
		margin-block: 1rem;
	}
	.unseen {
		position: absolute;
		overflow: hidden;
		width: 1px;
		height: 1px;
		clip-path: inset(50%);
		white-space: nowrap;
	}
	.failure {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: 0.75rem;
		margin-block: 0.75rem;
	}
	h2 {
		margin-top: 1.25rem;
		font-size: var(--small);
		color: var(--mute);
		margin-bottom: 0.375rem;
	}
	ul {
		margin: 0;
		padding: 0;
	}
	.more {
		display: flex;
		justify-content: center;
		margin-top: 1rem;
	}
	.more :global([aria-disabled='true']) {
		opacity: 0.5;
		cursor: default;
	}
</style>

<!-- Every filter. A choice applies at once: the list behind shows it. -->
<script lang="ts">
	import SlidersHorizontal from '@lucide/svelte/icons/sliders-horizontal';
	import type { components } from '../api/schema';
	import { formatNumber } from '../i18n/format';
	import { locale } from '../i18n/locale.svelte';
	import { m } from '#lib/paraglide/messages.js';
	import type { Loaded } from '../status/sync';
	import { Button, Checkbox, ErrorMessage, Panel, Select, TextField } from '../ui';
	import {
		folderTree,
		hidesSpam,
		isStart,
		PLACES,
		sameFolder,
		START,
		STATES,
		STATISTICS,
		withState,
		type Filters,
		type Folder,
		type InStatistics,
		type RelativePeriod
	} from './filters';
	import { PLACE_NAMES, STATE_NAMES, STATISTICS_NAMES, tagName } from './names';

	type Schemas = components['schemas'];

	interface Props {
		filters: Filters;
		tags: Loaded<Schemas['TagDto'][]>;
		accounts: Loaded<Schemas['AccountsDto']>;
		folders: Loaded<Schemas['MailFoldersDto']>;
		/** How many mails match; `null` while it is not known. */
		total: number | null;
		/** `total` counts conversations. */
		grouped?: boolean;
		onchange: (filters: Filters) => void;
	}

	let { filters, tags, accounts, folders, total, grouped = false, onchange }: Props = $props();

	let open = $state(false);
	/** "Chosen dates" shows its fields before a date is given. */
	let choosing = $state(false);

	const set = (change: Partial<Filters>) => onchange({ ...filters, ...change });
	const toggled = <T,>(list: T[], item: T, on: boolean): T[] =>
		on ? [...list, item] : list.filter((other) => other !== item);

	const hasFolder = (folder: Folder) => filters.folders.some((one) => sameFolder(one, folder));
	const setFolder = (folder: Folder, on: boolean) =>
		set({
			folders: on
				? [...filters.folders, folder]
				: filters.folders.filter((one) => !sameFolder(one, folder))
		});

	const trees = $derived(
		(accounts.data?.accounts ?? [])
			.map(({ id, email }) => {
				const own = (folders.data?.folders ?? []).filter((folder) => folder.account_id === id);
				return { id, email, nodes: folderTree(own.map((folder) => folder.path)) };
			})
			.filter(({ nodes }) => nodes.length > 0)
	);

	type DateChoice = 'any' | RelativePeriod | 'custom';
	const chosen = $derived(
		filters.period && !('last' in filters.period) ? filters.period : { from: null, to: null }
	);
	const dateChoice = $derived<DateChoice>(
		filters.period === null
			? choosing
				? 'custom'
				: 'any'
			: 'last' in filters.period
				? filters.period.last
				: 'custom'
	);
	function setDate(choice: DateChoice) {
		choosing = choice === 'custom';
		if (choice === 'any' || choice === 'custom') set({ period: null });
		else set({ period: { last: choice } });
	}
	/**
	 * A browser says `change` at each digit of a year being typed (0002, 0020…): a date that
	 * makes no sense yet waits for the field to be left, and is dropped if it still does not.
	 */
	function setDay(end: 'from' | 'to', input: HTMLInputElement, left: boolean) {
		const day = input.value;
		if (day === (chosen[end] ?? '')) return;
		const period = { ...chosen, [end]: day || null };
		const plausible = day === '' ? left : day >= '1970';
		const ordered = !period.from || !period.to || period.from <= period.to;
		if (!plausible || (!ordered && !left)) {
			if (left) input.value = chosen[end] ?? '';
			return;
		}
		choosing = true;
		set({ period: period.from || period.to ? period : null });
	}

	function clear() {
		choosing = false;
		onchange(START);
	}

	const texts = $derived(
		grouped
			? {
					none: m.filters_show_conversations_none,
					one: m.filters_show_conversations_one,
					many: m.filters_show_conversations
				}
			: { none: m.filters_show_none, one: m.filters_show_one, many: m.filters_show }
	);
	const show = $derived(
		total === null
			? m.filters_close()
			: total === 0
				? texts.none()
				: total === 1
					? texts.one()
					: texts.many({ count: formatNumber(total, locale.current) })
	);
</script>

<Panel label={m.filters_title()} icon={SlidersHorizontal} bind:open>
	<div class="groups">
		<fieldset>
			<legend>{m.filters_state()}</legend>
			<div class="columns">
				{#each STATES as state (state)}
					<Checkbox
						label={STATE_NAMES[state]()}
						checked={filters.states.includes(state)}
						onchange={(on: boolean) => onchange(withState(filters, state, on))}
					/>
				{/each}
				<!-- Off and disabled while junk, phishing or the spam tag is asked for. -->
				<Checkbox
					label={m.filters_hide_spam()}
					checked={hidesSpam(filters)}
					disabled={filters.spamHidden && !hidesSpam(filters)}
					onchange={(on: boolean) => set({ spamHidden: on })}
				/>
			</div>
		</fieldset>

		<fieldset>
			<legend>{m.filters_tag()}</legend>
			{#if tags.failed && !tags.data}
				<ErrorMessage alert={false}>{m.filters_unavailable()}</ErrorMessage>
			{/if}
			<div class="columns">
				{#each tags.data ?? [] as tag (tag.key)}
					<Checkbox
						label={tagName(tag.key, tags.data ?? [])}
						color={tag.color}
						checked={filters.tags.includes(tag.key)}
						onchange={(on: boolean) => set({ tags: toggled(filters.tags, tag.key, on) })}
					/>
				{/each}
				<Checkbox
					label={m.filters_untagged()}
					checked={filters.untagged}
					onchange={(on: boolean) => set({ untagged: on })}
				/>
			</div>
		</fieldset>

		<!-- With one account, the choice changes nothing. -->
		{#if (accounts.data?.accounts.length ?? 0) > 1 || filters.accounts.length > 0}
			<fieldset>
				<legend>{m.filters_account()}</legend>
				{#each accounts.data?.accounts ?? [] as { id, email } (id)}
					<Checkbox
						label={email}
						checked={filters.accounts.includes(id)}
						onchange={(on: boolean) => set({ accounts: toggled(filters.accounts, id, on) })}
					/>
				{/each}
			</fieldset>
		{/if}

		<fieldset>
			<legend>{m.filters_date()}</legend>
			<Select
				label={m.filters_date()}
				hideLabel
				value={dateChoice}
				options={[
					{ value: 'any', label: m.period_any() },
					{ value: 'today', label: m.period_today() },
					{ value: '2d', label: m.period_2d() },
					{ value: '7d', label: m.period_7d() },
					{ value: '30d', label: m.period_30d() },
					{ value: 'custom', label: m.period_custom() }
				]}
				onchange={setDate}
			/>
			{#if dateChoice === 'custom'}
				<div class="days">
					<TextField
						label={m.period_from()}
						type="date"
						value={chosen.from ?? ''}
						max={chosen.to ?? undefined}
						onchange={(event: Event & { currentTarget: HTMLInputElement }) =>
							setDay('from', event.currentTarget, false)}
						onblur={(event: Event & { currentTarget: HTMLInputElement }) =>
							setDay('from', event.currentTarget, true)}
					/>
					<TextField
						label={m.period_to()}
						type="date"
						value={chosen.to ?? ''}
						min={chosen.from ?? undefined}
						onchange={(event: Event & { currentTarget: HTMLInputElement }) =>
							setDay('to', event.currentTarget, false)}
						onblur={(event: Event & { currentTarget: HTMLInputElement }) =>
							setDay('to', event.currentTarget, true)}
					/>
				</div>
			{/if}
		</fieldset>

		<fieldset>
			<legend>{m.filters_statistics()}</legend>
			<Select
				label={m.filters_statistics()}
				hideLabel
				value={filters.statistics ?? 'all'}
				options={[
					{ value: 'all' as const, label: m.filters_statistics_all() },
					...STATISTICS.map((value) => ({ value, label: STATISTICS_NAMES[value]() }))
				]}
				onchange={(value: InStatistics | 'all') =>
					set({ statistics: value === 'all' ? null : value })}
			/>
		</fieldset>

		<fieldset>
			<legend>{m.filters_folder()}</legend>
			<div class="columns">
				{#each PLACES as place (place)}
					<Checkbox
						label={PLACE_NAMES[place]()}
						checked={filters.places.includes(place)}
						onchange={(on: boolean) => set({ places: toggled(filters.places, place, on) })}
					/>
				{/each}
			</div>
			{#if folders.failed && !folders.data}
				<ErrorMessage alert={false}>{m.filters_unavailable()}</ErrorMessage>
			{/if}
			{#each trees as { id, email, nodes } (id)}
				<div role="group" aria-label={email}>
					{#if trees.length > 1 || (accounts.data?.accounts.length ?? 0) > 1}
						<p class="account">{email}</p>
					{/if}
					{#each nodes as { path, name, depth } (path)}
						<div class="folder" style:--depth={Math.min(depth, 5)}>
							<Checkbox
								label={name}
								checked={hasFolder({ account: id, path })}
								onchange={(on: boolean) => setFolder({ account: id, path }, on)}
							/>
						</div>
					{/each}
				</div>
			{/each}
		</fieldset>
	</div>

	<div class="end">
		<Button disabled={isStart(filters)} onclick={clear}>{m.filters_clear()}</Button>
		<Button variant="primary" onclick={() => (open = false)}>{show}</Button>
	</div>
</Panel>

<style>
	.groups {
		display: grid;
		gap: 1.125rem;
		padding-block: 0.375rem 1rem;
	}
	/* The widest a floating panel may be, less its sides. */
	@media (min-width: 600px) {
		.groups {
			width: 21.75rem;
			max-width: 100%;
		}
	}
	fieldset {
		display: grid;
		min-width: 0;
		margin: 0;
		padding: 0;
		border: 0;
	}
	legend {
		margin-bottom: 0.25rem;
		padding: 0;
		font-weight: 600;
	}
	.columns {
		display: grid;
		grid-template-columns: repeat(auto-fill, minmax(min(100%, 9.5rem), 1fr));
		column-gap: 1rem;
	}
	.days {
		display: grid;
		grid-template-columns: repeat(auto-fit, minmax(min(100%, 9rem), 1fr));
		gap: 0.75rem;
		margin-top: 0.75rem;
	}
	.account {
		margin-top: 0.75rem;
		color: var(--mute);
		font-size: var(--small);
		overflow-wrap: anywhere;
	}
	.folder {
		padding-left: calc(var(--depth) * 1.25rem);
	}
	/* Always in sight, whatever the length of the panel. */
	.end {
		position: sticky;
		bottom: -0.5rem;
		display: flex;
		flex-wrap: wrap;
		justify-content: space-between;
		gap: 0.5rem;
		margin-inline: -1rem;
		padding: 0.75rem 1rem;
		border-top: 1px solid var(--line);
		background: var(--bg);
	}
	@media (max-width: 599.98px) {
		.end {
			bottom: calc(-1.25rem - env(safe-area-inset-bottom));
			padding-bottom: calc(1rem + env(safe-area-inset-bottom));
		}
	}
</style>

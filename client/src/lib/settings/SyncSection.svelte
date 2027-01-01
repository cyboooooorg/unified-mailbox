<!-- The pause of the automatic reading, the full resync, and the mails gone from a mailbox. -->
<script lang="ts">
	import { m } from '#lib/paraglide/messages.js';
	import { pruneState, type PruneState } from '../accounts/prune';
	import { api } from '../api/app';
	import { describeError, genericError } from '../api/errors';
	import type { components } from '../api/schema';
	import { formatDateTime, formatNumber, formatTime } from '../i18n/format';
	import { locale } from '../i18n/locale.svelte';
	import { resyncResult } from '../i18n/resync';
	import { inTime, type Loaded } from '../status/sync';
	import { Button, Checkbox, Dialog, ErrorMessage } from '../ui';
	import Section from './Section.svelte';

	type Schemas = components['schemas'];

	interface Props {
		sync: Loaded<Schemas['SyncStatusDto']>;
		accounts: Loaded<Schemas['AccountsDto']>;
		/** The last full resync, running or not. */
		job: Schemas['JobDto'] | null;
		/** The pause changed. */
		onpaused: () => void;
		/** The server accepted a full resync. */
		onresync: (jobId: number) => void;
		/** The user confirmed the missing mails of the accounts, and no event says so. */
		onconfirmed: () => void;
	}

	let { sync, accounts, job, onpaused, onresync, onconfirmed }: Props = $props();

	const number = (value: number) => formatNumber(value, locale.current);

	// The next reading comes, and its hour passes.
	let tick = $state(0);
	$effect(() => {
		const timer = setInterval(() => tick++, 30_000);
		return () => clearInterval(timer);
	});
	const now = $derived.by(() => {
		void tick;
		void sync;
		return new Date();
	});

	const status = $derived.by(() => {
		if (!sync.data) return '';
		const { paused, running, next_sync_at } = sync.data;
		if (paused) return m.sync_paused();
		if (running) return m.sync_running();
		if (next_sync_at === null) return m.sync_on();
		const next = new Date(next_sync_at);
		if (next <= now) return m.sync_next_soon();
		return m.sync_next({ time: formatTime(next, locale.current) });
	});

	const running = $derived(job?.status === 'running');
	const result = $derived(job?.status === 'succeeded' ? resyncResult(job) : null);

	const listed = $derived(accounts.data?.accounts ?? []);
	const inState = (all: Schemas['AccountDto'][], state: PruneState) =>
		all.filter((account) => pruneState(account) === state);
	const skipped = $derived(inState(listed, 'skipped'));
	const suspended = $derived(inState(listed, 'suspended'));
	const confirmed = $derived(inState(listed, 'confirmed'));
	const missing = ({ email, prune }: Schemas['AccountDto']) => ({
		email,
		missing: number(prune?.missing ?? 0),
		kept: number(prune?.kept ?? 0)
	});

	let pausing = $state(false);
	let pauseError = $state<string | null>(null);

	async function setPaused(paused: boolean) {
		if (pausing) return;
		pausing = true;
		pauseError = null;
		try {
			const { data, error } = await api.PUT('/api/v1/sync/paused', { body: { paused } });
			if (data) onpaused();
			else pauseError = describeError(error);
		} catch {
			pauseError = genericError();
		} finally {
			pausing = false;
		}
	}

	/** Which dialog is open. */
	let asking = $state<'resync' | 'prune' | null>(null);
	let labels = $state(false);
	let sending = $state(false);
	/** What the dialog asks to confirm, read when it opens; `null` until then. */
	let toConfirm = $state.raw<Loaded<Schemas['AccountDto'][]>>({ data: null, failed: false });
	let opening = 0;
	let error = $state<string | null>(null);

	function askResync() {
		labels = false;
		error = null;
		asking = 'resync';
	}

	/** The server accepts the numbers it knows now: the dialog shows those. */
	async function askPrune() {
		error = null;
		asking = 'prune';
		toConfirm = { data: null, failed: false };
		const mine = ++opening;
		const data = await inTime(
			api.GET('/api/v1/accounts').then(({ data }) => data?.accounts ?? null)
		).catch(() => null);
		// Closed and opened again meanwhile: the next answer counts.
		if (mine !== opening) return;
		toConfirm = { data: data && inState(data, 'suspended'), failed: !data };
	}

	async function request(body: Schemas['ResyncRequest']) {
		if (sending) return;
		sending = true;
		error = null;
		try {
			const { data, error: refused } = await api.POST('/api/v1/sync/resync', { body });
			if (data) {
				asking = null;
				onresync(data.job_id);
				if (body.confirm_prune) onconfirmed();
			} else error = describeError(refused);
		} catch {
			error = genericError();
		} finally {
			sending = false;
		}
	}
</script>

<!-- Home links here. -->
<div id="sync">
	<Section title={m.sync_title()}>
		<div class="row">
			<div class="text">
				<strong>{m.sync_auto()}</strong>
				{#if sync.data}
					<span>{status}</span>
				{:else if !sync.failed}
					<span>{m.status_loading()}</span>
				{/if}
			</div>
			{#if sync.data}
				{@const { paused } = sync.data}
				<Button compact disabled={pausing} onclick={() => setPaused(!paused)}>
					{paused ? m.sync_resume() : m.sync_pause()}
				</Button>
			{/if}
			{#if sync.failed}
				<div class="wide">
					<ErrorMessage alert={false}>{m.status_unreachable()}</ErrorMessage>
				</div>
			{/if}
			{#if pauseError}
				<div class="wide"><ErrorMessage>{pauseError}</ErrorMessage></div>
			{/if}
		</div>

		<div class="row">
			<div class="text">
				<strong>{m.resync_title()}</strong>
				<span>{m.resync_text()}</span>
			</div>
			<Button compact disabled={running} onclick={askResync}>{m.resync_open()}</Button>
			{#if job}
				<div class="wide job">
					<p role="status">
						{#if running && job.done + job.failed === 0}
							{m.resync_under_way()}
						{:else if running}
							{m.resync_progress({
								done: number(job.done + job.failed),
								total: number(job.total ?? listed.length)
							})}
						{:else if job.status === 'succeeded'}
							{m.resync_done({
								when: formatDateTime(job.finished_at ?? job.created_at, locale.current)
							})}
						{:else if job.status === 'interrupted'}
							{m.resync_interrupted({
								when: formatDateTime(job.finished_at ?? job.created_at, locale.current)
							})}
						{:else}
							{m.resync_failed()}
						{/if}
					</p>
					{#if (running || job.status === 'interrupted') && sync.data?.paused}
						<p>{m.resync_paused()}</p>
					{/if}
					{#if result?.upToDate}
						<p>{m.resync_nothing()}</p>
					{:else if result}
						{#if result.groups.length > 0}
							<dl>
								{#each result.groups as { title, items } (title)}
									<div>
										<dt>{title}</dt>
										<dd>{items.join(', ')}</dd>
									</div>
								{/each}
							</dl>
						{/if}
						{#each result.warnings as warning (warning)}
							<ErrorMessage alert={false}>{warning}</ErrorMessage>
						{/each}
					{/if}
				</div>
			{/if}
		</div>

		{#if skipped.length + suspended.length + confirmed.length > 0}
			<div class="prune">
				{#each suspended as account (account.id)}
					<ErrorMessage alert={false}>{m.prune_suspended(missing(account))}</ErrorMessage>
				{/each}
				{#if suspended.length > 0}
					<div><Button compact onclick={askPrune}>{m.prune_open()}</Button></div>
				{/if}
				{#each confirmed as { id, email } (id)}
					<p>{m.prune_confirmed({ email })}</p>
				{/each}
				{#each skipped as { id, email } (id)}
					<p>{m.prune_skipped({ email })}</p>
				{/each}
			</div>
		{/if}
	</Section>
</div>

<Dialog
	bind:open={() => asking === 'resync', (open: boolean) => (asking = open ? 'resync' : null)}
	title={m.resync_dialog_title()}
	description={m.resync_dialog_text()}
>
	<div>
		<Checkbox label={m.resync_labels()} bind:checked={labels} />
		<p class="help">{m.resync_labels_text()}</p>
	</div>
	{#if error}
		<ErrorMessage>{error}</ErrorMessage>
	{/if}
	{#snippet actions()}
		<Button onclick={() => (asking = null)}>{m.action_cancel()}</Button>
		<Button
			variant="primary"
			disabled={sending}
			onclick={() => request(labels ? { sync_labels: true } : {})}
		>
			{m.resync_start()}
		</Button>
	{/snippet}
</Dialog>

<Dialog
	bind:open={() => asking === 'prune', (open: boolean) => (asking = open ? 'prune' : null)}
	title={m.prune_dialog_title()}
	description={m.prune_dialog_text()}
>
	{#if toConfirm.failed}
		<ErrorMessage>{m.status_unreachable()}</ErrorMessage>
	{:else if !toConfirm.data}
		<p>{m.status_loading()}</p>
	{:else if toConfirm.data.length === 0}
		<p>{m.prune_dialog_none()}</p>
	{:else}
		<ul>
			{#each toConfirm.data as account (account.id)}
				<li>{m.prune_dialog_account(missing(account))}</li>
			{/each}
		</ul>
		<p>{m.prune_dialog_check()}</p>
	{/if}
	{#if error}
		<ErrorMessage>{error}</ErrorMessage>
	{/if}
	{#snippet actions()}
		<Button onclick={() => (asking = null)}>{m.action_cancel()}</Button>
		<Button
			variant="primary"
			disabled={sending || !toConfirm.data?.length}
			onclick={() => request({ confirm_prune: true })}
		>
			{m.prune_confirm()}
		</Button>
	{/snippet}
</Dialog>

<style>
	/* With large text, the button goes under the words. */
	.row {
		display: flex;
		flex-wrap: wrap;
		gap: 0.75rem 1rem;
		align-items: center;
	}
	.row + .row,
	.prune {
		padding-top: 1.25rem;
		border-top: 1px solid var(--line);
	}
	.text {
		display: grid;
		flex: 1 1 11rem;
		min-width: 0;
		overflow-wrap: anywhere;
	}
	.text span,
	.job > p,
	.prune > p,
	.help {
		color: var(--mute);
	}
	.wide {
		flex-basis: 100%;
		min-width: 0;
	}
	.job,
	.prune {
		display: grid;
		gap: 0.75rem;
		overflow-wrap: anywhere;
	}
	/* The name of a group over what it holds: side by side, a phone has no room. */
	dl {
		display: grid;
		gap: 0.5rem;
		margin: 0;
	}
	dt {
		font-weight: 600;
	}
	dd {
		margin: 0;
	}
	ul {
		margin: 0;
		padding-left: 1.25rem;
	}
	@media (min-width: 600px) {
		dl > div {
			display: grid;
			grid-template-columns: 7rem minmax(0, 1fr);
			gap: 1rem;
		}
	}
</style>

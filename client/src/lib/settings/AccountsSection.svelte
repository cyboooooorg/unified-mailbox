<script lang="ts">
	import Ellipsis from '@lucide/svelte/icons/ellipsis';
	import X from '@lucide/svelte/icons/x';
	import { untrack } from 'svelte';
	import { goto } from '$app/navigation';
	import { m } from '#lib/paraglide/messages.js';
	import { askConsent } from '../accounts/consent';
	import type { Removal } from '../accounts/removals';
	import { api } from '../api/app';
	import { describeError, genericError } from '../api/errors';
	import type { components } from '../api/schema';
	import { accountProblem, accountSummary, PROVIDER_NAMES } from '../i18n/account';
	import { formatNumber } from '../i18n/format';
	import { historyStatus } from '../i18n/history';
	import { locale } from '../i18n/locale.svelte';
	import type { Loaded } from '../status/sync';
	import { Button, Checkbox, Dialog, ErrorMessage, IconButton, Menu, type MenuItem } from '../ui';
	import Section from './Section.svelte';

	type Account = components['schemas']['AccountDto'];

	interface Props {
		accounts: Loaded<components['schemas']['AccountsDto']>;
		/** The running ones: an import says how far it is there. */
		jobs: components['schemas']['JobDto'][];
		removals: Removal[];
		/** The server started to remove an account; without a job, it already had. */
		onremove: (account: Account, jobId: number | null) => void;
		/** Takes a failed removal off the screen. */
		ondismiss: (jobId: number) => void;
		/** An import was turned on or off: the accounts are to be loaded again at once. */
		onhistory: () => void;
	}

	let { accounts, jobs, removals, onremove, ondismiss, onhistory }: Props = $props();

	// Until the accounts are loaded again, one being removed is still among them.
	const kept = $derived(
		(accounts.data?.accounts ?? []).filter(
			({ id }) => !removals.some((removal) => removal.accountId === id)
		)
	);

	let error = $state<string | null>(null);
	let busy = $state(false);

	// "4 minutes ago" ages, and starts again when the accounts are loaded.
	let tick = $state(0);
	$effect(() => {
		const timer = setInterval(() => tick++, 60_000);
		return () => clearInterval(timer);
	});
	const now = $derived.by(() => {
		void tick;
		void accounts;
		return new Date();
	});

	async function consent(target: Parameters<typeof askConsent>[0]) {
		if (busy) return;
		busy = true;
		error = await askConsent(target);
		busy = false;
	}

	/** Fixed app paths: there is nothing to resolve against a base. */
	function openForm(query: string) {
		// eslint-disable-next-line svelte/no-navigation-without-resolve
		void goto(`/settings/accounts/imap?${query}`);
	}

	const connectable = $derived(accounts.data?.connectable ?? []);
	const providers = $derived<MenuItem[]>([
		...connectable
			.filter((provider) => provider !== 'imap')
			.map((provider) => ({
				label: PROVIDER_NAMES[provider],
				onselect: () => void consent({ provider })
			})),
		// Last, since "another mailbox" is what is left.
		...(connectable.includes('imap')
			? [
					{ label: m.accounts_proton(), onselect: () => openForm('kind=proton') },
					{ label: m.accounts_imap_other(), onselect: () => openForm('kind=other') }
				]
			: [])
	]);

	function reconnect(account: Account) {
		if (account.provider === 'imap') openForm(`account=${account.id}`);
		else void consent({ id: account.id });
	}

	function actions(account: Account): MenuItem[] {
		const remove = { label: m.accounts_remove(), onselect: () => ask(account) };
		// Next to a Reconnect button, the menu does not repeat it.
		return account.status === 'needs_reconnect'
			? [remove]
			: [{ label: m.accounts_reconnect(), onselect: () => reconnect(account) }, remove];
	}

	/** What the user wants, by account, until the accounts are loaded with it. */
	let wanted = $state<Record<number, boolean>>({});
	const sending: Record<number, true> = {};
	// A load asked for after the server accepted: the accounts tell it from now on.
	$effect(() => {
		void accounts.data;
		untrack(() => {
			for (const id of Object.keys(wanted).map(Number)) if (!(id in sending)) delete wanted[id];
		});
	});

	/** One request at a time for an account: the last press wins. */
	async function setHistory({ id }: Account, enabled: boolean) {
		wanted[id] = enabled;
		if (id in sending) return;
		sending[id] = true;
		error = null;
		try {
			let sent: boolean;
			do {
				sent = wanted[id];
				const {
					data,
					error: body,
					response
				} = await api.PUT('/api/v1/accounts/{id}/history', {
					params: { path: { id } },
					body: { enabled: sent }
				});
				// 404: another device removed the account, which the load shows.
				if (!data && response.status !== 404) {
					error = describeError(body);
					delete wanted[id];
					return;
				}
			} while (wanted[id] !== sent);
			delete sending[id];
			onhistory();
		} catch {
			error = genericError();
			delete wanted[id];
		} finally {
			delete sending[id];
		}
	}

	let removing = $state(false);
	let asked = $state<Account | null>(null);
	let removeError = $state<string | null>(null);

	function ask(account: Account) {
		asked = account;
		removeError = null;
		removing = true;
	}

	/** In the dialog, or under the list when it was closed meanwhile. */
	function fail(account: Account, text: string) {
		if (removing && asked === account) removeError = text;
		else error = text;
	}

	async function remove() {
		if (!asked || busy) return;
		const account = asked;
		busy = true;
		removeError = null;
		try {
			const {
				data,
				error: body,
				response
			} = await api.DELETE('/api/v1/accounts/{id}', {
				params: { path: { id: account.id } }
			});
			// 404: another device already did it.
			if (data || response.status === 404) {
				if (asked === account) removing = false;
				onremove(account, data?.job_id ?? null);
			} else {
				fail(account, describeError(body));
			}
		} catch {
			fail(account, genericError());
		} finally {
			busy = false;
		}
	}
</script>

<!-- Goes to the next line after the @ rather than in the middle of a word. -->
{#snippet address(email: string)}
	{@const at = email.lastIndexOf('@') + 1}
	{email.slice(0, at)}<wbr />{email.slice(at)}
{/snippet}

<!-- The audit log links here. -->
<div id="accounts">
	<Section title={m.accounts_title()}>
		{#if accounts.failed}
			<ErrorMessage alert={false}>{m.status_unreachable()}</ErrorMessage>
		{:else if !accounts.data}
			<p>{m.status_loading()}</p>
		{/if}
		{#if accounts.data}
			{#if kept.length + removals.length > 0}
				<ul>
					{#each kept as account (account.id)}
						{@const problem = accountProblem(account)}
						{@const history = historyStatus(
							account,
							jobs.find(({ id }) => id === account.history.job_id),
							now,
							kept.some((other) => other.id !== account.id && other.history.running)
						)}
						<li>
							<div class="text">
								<strong>{@render address(account.email)}</strong>
								<span>{accountSummary(account, now)}</span>
							</div>
							<div class="more">
								<Menu
									label={m.accounts_actions({ email: account.email })}
									icon={Ellipsis}
									items={actions(account)}
								/>
							</div>
							{#if problem}
								<div class="problem">
									<ErrorMessage alert={false}>{problem}</ErrorMessage>
									{#if account.status === 'needs_reconnect'}
										<Button
											aria-label={m.accounts_reconnect_label({ email: account.email })}
											disabled={busy}
											onclick={() => reconnect(account)}
										>
											{m.accounts_reconnect()}
										</Button>
									{/if}
								</div>
							{/if}
							<div class="history" role="group" aria-label={account.email}>
								<Checkbox
									label={m.accounts_history()}
									checked={wanted[account.id] ?? account.history_enabled}
									onchange={(on: boolean) => void setHistory(account, on)}
								/>
								{#if history.text}<span>{history.text}</span>{/if}
								{#if history.error}
									<ErrorMessage alert={false}>{history.error}</ErrorMessage>
								{/if}
							</div>
						</li>
					{/each}
					{#each removals as removal (removal.jobId)}
						<li>
							<div class="text">
								<strong>
									{#if removal.email}
										{@render address(removal.email)}
									{:else}
										{m.accounts_removing_unnamed()}
									{/if}
								</strong>
								{#if !removal.failed}
									<span>
										{removal.total === null
											? m.accounts_removing()
											: m.accounts_removing_progress({
													done: formatNumber(removal.done, locale.current),
													total: formatNumber(removal.total, locale.current)
												})}
									</span>
								{/if}
							</div>
							{#if removal.failed}
								<div class="more">
									<IconButton
										label={m.accounts_dismiss()}
										icon={X}
										onclick={() => ondismiss(removal.jobId)}
									/>
								</div>
								<div class="problem">
									<ErrorMessage>{m.accounts_removal_failed()}</ErrorMessage>
								</div>
							{/if}
						</li>
					{/each}
				</ul>
				{#if kept.length > 0}<p class="note">{m.accounts_history_note()}</p>{/if}
			{:else}
				<p>{m.accounts_none()}</p>
			{/if}
			{#if error}
				<ErrorMessage>{error}</ErrorMessage>
			{/if}
			<div class="connect"><Menu label={m.accounts_connect()} items={providers} /></div>
		{/if}
	</Section>
</div>

<Dialog
	bind:open={removing}
	title={m.accounts_remove_title()}
	description={m.accounts_remove_text({ email: asked?.email ?? '' })}
>
	{#if removeError}
		<ErrorMessage>{removeError}</ErrorMessage>
	{/if}
	{#snippet actions()}
		<Button onclick={() => (removing = false)}>{m.action_cancel()}</Button>
		<Button variant="primary" disabled={busy} onclick={remove}>{m.accounts_remove()}</Button>
	{/snippet}
</Dialog>

<style>
	ul {
		margin: 0;
		padding: 0;
		list-style: none;
	}
	li {
		display: grid;
		grid-template-columns: minmax(0, 1fr) auto;
		gap: 0.5rem 1rem;
		align-items: center;
		padding: var(--row-y) 0;
	}
	li + li {
		border-top: 1px solid var(--line);
	}
	li:first-child {
		padding-top: 0;
	}
	li:last-child {
		padding-bottom: 0;
	}
	.text {
		display: grid;
		overflow-wrap: anywhere;
	}
	.text span,
	.history > span,
	.note {
		color: var(--mute);
	}
	.history {
		display: grid;
		grid-column: 1 / -1;
		gap: 0.25rem;
		justify-items: start;
		overflow-wrap: anywhere;
	}
	/* The dots, not the button around them, end where the lines and the buttons do. */
	.more {
		display: grid;
		margin-right: calc((19px - var(--control)) / 2);
	}
	.problem {
		display: flex;
		grid-column: 1 / -1;
		align-items: center;
		justify-content: space-between;
		gap: 0.75rem 1rem;
	}
	.problem > :global(button) {
		flex: none;
	}
	.connect {
		display: grid;
		justify-items: start;
	}
	@media (max-width: 599.98px) {
		.problem {
			flex-direction: column;
			align-items: stretch;
		}
		/* A thumb reaches it anywhere. */
		.connect {
			justify-items: stretch;
		}
	}
</style>

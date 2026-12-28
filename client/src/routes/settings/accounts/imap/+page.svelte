<script lang="ts">
	import { onDestroy } from 'svelte';
	import { goto } from '$app/navigation';
	import { page } from '$app/state';
	import { m } from '#lib/paraglide/messages.js';
	import {
		certificateCommand,
		groupFingerprint,
		parsePort,
		PRESETS,
		type MailboxKind
	} from '../../../../lib/accounts/imap';
	import PageTitle from '../../../../lib/nav/PageTitle.svelte';
	import { api } from '../../../../lib/api/app';
	import { describeError, genericError } from '../../../../lib/api/errors';
	import type { components } from '../../../../lib/api/schema';
	import {
		Button,
		Dialog,
		ErrorMessage,
		messages,
		RadioGroup,
		TextField
	} from '../../../../lib/ui';

	type Tls = components['schemas']['ImapTlsDto'];

	/** The account to reconnect; `null` to connect a new one. */
	const accountId = page.url.searchParams.has('account')
		? Number(page.url.searchParams.get('account'))
		: null;

	const asked: MailboxKind = page.url.searchParams.get('kind') === 'proton' ? 'proton' : 'other';

	let kind = $state(asked);
	let email = $state('');
	let host = $state('');
	let port = $state('');
	let tls = $state<Tls>('tls');
	let username = $state('');
	let password = $state('');
	let authservId = $state('');
	let error = $state<string | null>(null);
	let busy = $state(false);

	function choose(next: MailboxKind) {
		kind = next;
		({ host, port, tls } = PRESETS[next]);
	}
	choose(asked);

	let accountState = $state<'ready' | 'loading' | 'missing' | 'unreachable'>(
		accountId === null ? 'ready' : 'loading'
	);

	/** The server only gives the address back, never the other settings. */
	async function loadAccount() {
		try {
			const { data } = await api.GET('/api/v1/accounts');
			if (!data) return (accountState = 'unreachable');
			const account = data.accounts.find(
				({ id, provider }) => id === accountId && provider === 'imap'
			);
			if (!account) return (accountState = 'missing');
			email = account.email;
			if (account.last_error === 'imap_bridge_login_refused') choose('proton');
			accountState = 'ready';
		} catch {
			accountState = 'unreachable';
		}
	}
	if (accountId !== null) void loadAccount();

	/** The certificate the user accepted, for this server only. */
	let trusted: { host: string; port: number; fingerprint: string } | null = null;
	let unknown = $state<{
		host: string;
		port: number;
		tls: Tls;
		fingerprint: string;
		kind: MailboxKind;
		changed: boolean;
	} | null>(null);
	let asking = $state(false);

	function leave() {
		// eslint-disable-next-line svelte/no-navigation-without-resolve
		return goto('/settings');
	}

	// The server may take 30 seconds: its answer must not move someone who left.
	const left = new AbortController();
	onDestroy(() => left.abort());

	async function connect() {
		if (busy) return;
		error = null;
		const portNumber = parsePort(port);
		if (portNumber === null) {
			error = m.imap_port_invalid();
			return;
		}
		const server = { host: host.trim(), port: portNumber };
		const certificate =
			trusted?.host === server.host && trusted.port === server.port ? trusted.fingerprint : null;
		const body = {
			...server,
			tls,
			username: username.trim(),
			password,
			certificate,
			authserv_id: (kind === 'other' && authservId.trim()) || null
		};
		busy = true;
		try {
			const { data, error: failure } =
				accountId === null
					? await api.POST('/api/v1/accounts/imap', {
							body: { email: email.trim(), ...body },
							signal: left.signal
						})
					: await api.POST('/api/v1/accounts/{id}/reconnect/imap', {
							params: { path: { id: accountId } },
							body,
							signal: left.signal
						});
			if (left.signal.aborted) return;
			if (!data) {
				error =
					failure?.error?.code === 'invalid_request' ? m.imap_invalid() : describeError(failure);
			} else if (data.status === 'certificate_unknown') {
				unknown = {
					...server,
					tls,
					fingerprint: data.fingerprint,
					kind,
					changed: certificate !== null
				};
				asking = true;
			} else {
				messages.show(
					data.status === 'connected'
						? m.accounts_connected({ email: email.trim() })
						: m.accounts_reconnected({ email })
				);
				await leave();
			}
		} catch {
			if (!left.signal.aborted) error = genericError();
		} finally {
			busy = false;
		}
	}

	function submit(event: SubmitEvent) {
		event.preventDefault();
		void connect();
	}

	function trust() {
		trusted = unknown;
		asking = false;
		void connect();
	}

	const title = $derived(
		accountId !== null
			? m.imap_title_reconnect()
			: kind === 'proton'
				? m.imap_title_proton()
				: m.imap_title_other()
	);
</script>

<PageTitle {title} />

<main>
	<h1>{title}</h1>
	{#if accountState === 'loading'}
		<p>{m.status_loading()}</p>
	{:else if accountState !== 'ready'}
		<ErrorMessage>
			{accountState === 'missing' ? m.imap_account_missing() : m.status_unreachable()}
		</ErrorMessage>
		<div class="buttons"><Button onclick={leave}>{m.consent_back()}</Button></div>
	{:else}
		{#if accountId !== null}
			<p class="address">{email}</p>
			<RadioGroup
				label={m.imap_kind()}
				value={kind}
				options={[
					{ value: 'proton', label: m.accounts_proton() },
					{ value: 'other', label: m.imap_kind_other() }
				]}
				onchange={choose}
			/>
		{/if}
		<p class="help">{kind === 'proton' ? m.imap_help_proton() : m.imap_help_other()}</p>
		<form onsubmit={submit}>
			{#if accountId === null}
				<TextField
					label={m.imap_email()}
					bind:value={email}
					type="email"
					autocomplete="off"
					required
				/>
			{/if}
			<div class="server">
				<TextField
					label={m.imap_host()}
					bind:value={host}
					autocomplete="off"
					autocapitalize="none"
					autocorrect="off"
					spellcheck={false}
					required
				/>
				<TextField
					label={m.imap_port()}
					bind:value={port}
					inputmode="numeric"
					autocomplete="off"
					required
				/>
			</div>
			<RadioGroup
				label={m.imap_tls()}
				value={tls}
				options={[
					{ value: 'tls', label: 'TLS' },
					{ value: 'starttls', label: 'STARTTLS' }
				]}
				onchange={(next: Tls) => (tls = next)}
			/>
			<TextField
				label={m.imap_username()}
				bind:value={username}
				autocomplete="off"
				autocapitalize="none"
				autocorrect="off"
				spellcheck={false}
				required
			/>
			<TextField
				label={m.imap_password()}
				bind:value={password}
				type="password"
				autocomplete="off"
				required
			/>
			{#if kind === 'other'}
				<!-- Open to reconnect: leaving it empty would erase what the server has. -->
				<details open={accountId !== null}>
					<summary>{m.imap_advanced()}</summary>
					<div>
						<TextField
							label={m.imap_authserv()}
							bind:value={authservId}
							autocomplete="off"
							autocapitalize="none"
							autocorrect="off"
							spellcheck={false}
							aria-describedby="authserv-help"
						/>
						<p class="help" id="authserv-help">
							{m.imap_authserv_help()}
							{#if accountId !== null}{m.imap_authserv_again()}{/if}
						</p>
					</div>
				</details>
			{/if}
			{#if error}
				<ErrorMessage>{error}</ErrorMessage>
			{/if}
			<div class="buttons">
				<Button onclick={leave}>{m.action_cancel()}</Button>
				<Button type="submit" variant="primary" disabled={busy}>
					{accountId === null ? m.imap_submit() : m.accounts_reconnect()}
				</Button>
			</div>
		</form>
	{/if}
</main>

{#if unknown}
	<Dialog
		bind:open={asking}
		title={m.certificate_title()}
		description={(unknown.kind === 'proton' ? m.certificate_text_proton : m.certificate_text_other)(
			{
				server: `${unknown.host}:${unknown.port}`
			}
		)}
	>
		{#if unknown.changed}
			<ErrorMessage>{m.certificate_changed()}</ErrorMessage>
		{/if}
		<div class="certificate">
			<h3>{m.certificate_fingerprint()}</h3>
			<!-- One text for a copy or a screen reader: the gaps are only drawn. -->
			<code class="fingerprint">
				{#each groupFingerprint(unknown.fingerprint) as group, index (index)}<span>
						{group}
					</span>{/each}
			</code>
			<p>
				{unknown.kind === 'proton' ? m.certificate_compare_proton() : m.certificate_compare_other()}
			</p>
			<!-- An option is not cut at its hyphen. -->
			<code class="command">
				{#each certificateCommand(unknown.host, unknown.port, unknown.tls).split(' ') as word, index (index)}{index >
					0
						? ' '
						: ''}<span>{word}</span>{/each}
			</code>
		</div>
		{#snippet actions()}
			<Button onclick={() => (asking = false)}>{m.action_cancel()}</Button>
			<Button variant="primary" onclick={trust}>{m.certificate_trust()}</Button>
		{/snippet}
	</Dialog>
{/if}

<style>
	main {
		display: grid;
		gap: 1.25rem;
		width: 100%;
		max-width: 40rem;
		margin: 0 auto;
		padding: 1.75rem 1.125rem;
	}
	form,
	details > div {
		display: grid;
		gap: 1.25rem;
	}
	details > div {
		gap: 0.375rem;
		padding-top: 0.75rem;
	}
	.address {
		font-weight: 600;
		overflow-wrap: anywhere;
	}
	.help {
		color: var(--mute);
	}
	.server {
		display: grid;
		grid-template-columns: minmax(0, 1fr) 6rem;
		gap: 0.75rem;
	}
	summary {
		min-height: var(--control);
		align-content: center;
		font-weight: 600;
		cursor: pointer;
	}
	.buttons {
		display: flex;
		flex-wrap: wrap;
		justify-content: flex-end;
		gap: 0.5rem;
	}
	/* A thumb reaches them anywhere. */
	@media (max-width: 599.98px) {
		.buttons > :global(button) {
			flex: 1;
		}
	}
	.certificate {
		display: grid;
		gap: 0.5rem;
		min-width: 0;
	}
	h3 {
		margin: 0;
		font-size: inherit;
		font-weight: 600;
	}
	code {
		padding: 0.625rem 0.75rem;
		border-radius: var(--radius);
		background: var(--sel);
		font-size: 0.8125rem;
		overflow-wrap: anywhere;
	}
	.command span {
		display: inline-block;
		max-width: 100%;
	}
	.fingerprint {
		display: grid;
		grid-template-columns: repeat(auto-fill, 4ch);
		justify-content: space-between;
		gap: 0.25rem 1ch;
		font-size: 0.9375rem;
	}
</style>

<script lang="ts">
	import { goto } from '$app/navigation';
	import { api } from '../../lib/api/app';
	import { describeError, genericError } from '../../lib/api/errors';
	import { session } from '../../lib/auth/session.svelte';
	import { m } from '#lib/paraglide/messages.js';
	import { suggestDeviceName, validateDeviceName } from '../../lib/auth/device-name';
	import PageTitle from '../../lib/nav/PageTitle.svelte';
	import { Button, ErrorMessage, TextField } from '../../lib/ui';

	let code = $state('');
	let name = $state(suggestDeviceName(globalThis.navigator?.userAgent ?? ''));
	let error = $state<string | null>(null);
	let busy = $state(false);

	async function pair(event: SubmitEvent) {
		event.preventDefault();
		error = validateDeviceName(name);
		if (error) return;
		busy = true;
		try {
			const { data, error: body } = await api.POST('/api/v1/pairing', {
				body: { code: code.trim(), name: name.trim() }
			});
			if (data) {
				session.signIn(data.token);
				// eslint-disable-next-line svelte/no-navigation-without-resolve
				await goto('/', { replaceState: true });
			} else {
				error = describeError(body);
			}
		} catch {
			error = genericError();
		} finally {
			busy = false;
		}
	}
</script>

<PageTitle title={m.pair_title()} />

<main>
	<h1>{m.pair_title()}</h1>
	<p>{m.pair_intro_before()} <code>unified-mailbox pair-code</code>{m.pair_intro_after()}</p>
	<form onsubmit={pair}>
		<TextField
			label={m.pair_code_label()}
			bind:value={code}
			autocomplete="off"
			autocapitalize="characters"
			required
		/>
		<TextField label={m.pair_name_label()} bind:value={name} maxlength={64} required />
		{#if error}
			<ErrorMessage>{error}</ErrorMessage>
		{/if}
		<Button type="submit" variant="primary" disabled={busy}>{m.pair_submit()}</Button>
	</form>
</main>

<style>
	main {
		display: grid;
		gap: 1.5rem;
		width: 100%;
		max-width: 26rem;
		margin: 0 auto;
		padding: 2rem 1.125rem;
	}
	@media (min-width: 600px) {
		main {
			padding-top: 15vh;
		}
	}
	form {
		display: grid;
		justify-items: start;
		gap: 1.25rem;
	}
	form > :global(label) {
		width: 100%;
	}
	/* A thumb reaches it anywhere. */
	@media (max-width: 599.98px) {
		form > :global(button) {
			width: 100%;
		}
	}
	/* Goes whole to the next line rather than being cut at a hyphen. */
	code {
		display: inline-block;
		max-width: 100%;
		padding: 0 0.375rem;
		border-radius: 0.25rem;
		background: var(--sel);
		font-size: 0.875rem;
		overflow-wrap: anywhere;
	}
</style>

<!-- Where the server sends the browser back after a provider's consent page. -->
<script lang="ts">
	import { goto } from '$app/navigation';
	import { page } from '$app/state';
	import { m } from '#lib/paraglide/messages.js';
	import { session } from '../../../lib/auth/session.svelte';
	import { consentOutcome } from '../../../lib/i18n/account';
	import PageTitle from '../../../lib/nav/PageTitle.svelte';
	import { Button, ErrorMessage, messages } from '../../../lib/ui';

	const outcome = $derived(consentOutcome(page.url.searchParams.get('result')));

	function back() {
		// eslint-disable-next-line svelte/no-navigation-without-resolve
		void goto('/settings', { replaceState: true });
	}

	$effect(() => {
		if (!outcome.ok || !session.signedIn) return;
		messages.show(outcome.text);
		back();
	});
</script>

<PageTitle title={m.consent_title()} />

<main>
	<h1>{m.consent_title()}</h1>
	{#if outcome.ok}
		<p>{outcome.text}</p>
	{:else}
		<ErrorMessage>{outcome.text}</ErrorMessage>
	{/if}
	{#if session.signedIn}
		<Button variant="primary" onclick={back}>{m.consent_back()}</Button>
	{:else}
		<!-- The in-app browser of a phone, or another address than the one of the app. -->
		<p>{m.consent_close()}</p>
	{/if}
</main>

<style>
	main {
		display: grid;
		justify-items: start;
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
	@media (max-width: 599.98px) {
		main > :global(button) {
			width: 100%;
		}
	}
</style>

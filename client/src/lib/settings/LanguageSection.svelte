<script lang="ts">
	import { m } from '#lib/paraglide/messages.js';
	import { locales } from '#lib/paraglide/runtime.js';
	import { genericError } from '../api/errors';
	import { languageSync } from '../i18n/app';
	import { LANGUAGE_NAMES, locale, type Language } from '../i18n/locale.svelte';
	import { ErrorMessage, Select } from '../ui';
	import Section from './Section.svelte';

	const options = locales.map((code) => ({ value: code, label: LANGUAGE_NAMES[code] }));

	let error = $state<string | null>(null);

	async function choose(language: Language) {
		error = (await languageSync.choose(language)) ? null : genericError();
	}
</script>

<Section title={m.language_label()}>
	<div>
		<Select
			label={m.language_interface()}
			value={locale.current}
			{options}
			onchange={(language: Language) => choose(language)}
		/>
	</div>
	{#if error}
		<ErrorMessage>{error}</ErrorMessage>
	{/if}
</Section>

<style>
	div {
		max-width: 20rem;
	}
</style>

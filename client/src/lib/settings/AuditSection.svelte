<!-- The way to the audit log, which has a page of its own. -->
<script lang="ts">
	import { m } from '#lib/paraglide/messages.js';
	import Section from './Section.svelte';
</script>

<Section title={m.audit_title()}>
	<p>{m.audit_intro()}</p>
	<!-- A fixed app path: there is nothing to resolve against a base. -->
	<!-- eslint-disable-next-line svelte/no-navigation-without-resolve -->
	<a href="/settings/audit">{m.audit_open()}</a>
</Section>

<style>
	a {
		display: inline-flex;
		justify-self: start;
		align-items: center;
		min-height: 2.75rem;
		color: inherit;
		text-underline-offset: 0.2em;
	}
</style>

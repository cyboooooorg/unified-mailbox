<!-- The operators of the search, in the language of the screens. -->
<script lang="ts">
	import { m } from '#lib/paraglide/messages.js';

	const operators = $derived([
		{ example: m.search_help_from_example(), text: m.search_help_from() },
		{ example: m.search_help_tag_example(), text: m.search_help_tag() },
		{ example: m.search_help_in_example(), text: m.search_help_in() },
		{ example: m.search_help_is_example(), text: m.search_help_is() },
		{ example: m.search_help_after_example(), text: m.search_help_after() },
		{ example: m.search_help_before_example(), text: m.search_help_before() },
		{ example: m.search_help_account_example(), text: m.search_help_account() }
	]);
</script>

<div class="help">
	<p>{m.search_help_intro()}</p>
	<dl>
		{#each operators as { example, text } (example)}
			<div>
				<dt>{text}</dt>
				<dd>{example}</dd>
			</div>
		{/each}
	</dl>
	<p>{m.search_help_quotes()}</p>
</div>

<style>
	.help {
		display: grid;
		gap: 0.75rem;
		max-width: 24rem;
		padding-block: 0.75rem;
	}
	dl {
		display: grid;
		gap: 0.5rem;
		margin: 0;
	}
	dt {
		color: var(--mute);
		font-size: var(--small);
	}
	dd {
		margin: 0;
		font-weight: 600;
		overflow-wrap: anywhere;
	}
</style>

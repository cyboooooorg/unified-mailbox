<!-- One bar: on top from 600 px, at the bottom of the window below, where the layout puts it after the page. -->
<script lang="ts">
	import type { Component } from 'svelte';
	import Moon from '@lucide/svelte/icons/moon';
	import Sun from '@lucide/svelte/icons/sun';
	import { m } from '#lib/paraglide/messages.js';
	import { theme } from '../theme/theme.svelte';
	import { IconButton } from '../ui';
	import SimulationBadge from './SimulationBadge.svelte';

	interface Props {
		items: { href: string; label: string; icon: Component<{ size?: number }>; owns?: string }[];
		/** The path of the page on screen. */
		current: string;
	}

	let { items, current }: Props = $props();

	/** A page under an item, or the one it `owns`, belongs to it without being its page. */
	const ariaCurrent = (href: string, owns?: string) =>
		href === current
			? 'page'
			: current.startsWith(`${href}/`) || current === owns
				? 'true'
				: undefined;

	const other = $derived(theme.resolvedMode === 'dark' ? 'light' : 'dark');
</script>

<header>
	<span class="name">{m.app_title()}<SimulationBadge /></span>
	<nav aria-label={m.nav_label()}>
		<ul>
			{#each items as { href, label, icon: Icon, owns } (href)}
				<li>
					<!-- A fixed app path: there is nothing to resolve against a base. -->
					<!-- eslint-disable-next-line svelte/no-navigation-without-resolve -->
					<a {href} aria-current={ariaCurrent(href, owns)}>
						<Icon size={19} />
						<span>{label}</span>
					</a>
				</li>
			{/each}
		</ul>
	</nav>
	<span class="mode">
		<IconButton
			label={other === 'dark' ? m.nav_to_dark() : m.nav_to_light()}
			icon={other === 'dark' ? Moon : Sun}
			onclick={() => theme.set({ mode: other })}
		/>
	</span>
</header>

<style>
	header {
		display: flex;
		/* Large text goes to a second line rather than past the edge. */
		flex-wrap: wrap;
		align-items: center;
		gap: 0.25rem 1.25rem;
		padding: 0.75rem 1.5rem;
		background: var(--bg);
	}
	.name {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: 0 0.625rem;
		font-weight: 700;
	}
	.mode {
		margin-left: auto;
	}
	ul {
		display: flex;
		flex-wrap: wrap;
		gap: 0.375rem;
		margin: 0;
		padding: 0;
		list-style: none;
	}
	a {
		display: flex;
		align-items: center;
		gap: 0.5rem;
		min-height: var(--control);
		padding: 0.375rem 0.75rem;
		border-radius: var(--radius);
		color: var(--ink);
		text-decoration: none;
	}
	a[aria-current] {
		background: var(--sel);
		font-weight: 600;
	}
	@media (hover: hover) {
		a:hover {
			background: var(--sel);
		}
	}

	@media (max-width: 599.98px) {
		header {
			position: sticky;
			z-index: 5;
			bottom: 0;
			padding: 0.25rem 0.5rem calc(0.25rem + env(safe-area-inset-bottom));
			border-top: 1px solid var(--line);
		}
		.name,
		.mode {
			display: none;
		}
		nav {
			flex: 1;
		}
		ul {
			flex-wrap: nowrap;
		}
		li {
			flex: 1;
			min-width: 0;
		}
		a {
			flex-direction: column;
			justify-content: center;
			gap: 0.125rem;
			min-height: 3rem;
			padding: 0.25rem;
			/* With large text, three labels still fit side by side. */
			font-size: min(var(--small), 5.5vw);
			text-align: center;
		}
		a[aria-current] {
			background: none;
		}
		/* What takes the focus, and the messages, stay above the bar. */
		:global(:root) {
			--bottom-bar: 3.5rem;
			scroll-padding-bottom: 5rem;
		}
	}
</style>

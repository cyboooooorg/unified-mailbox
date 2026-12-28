<script lang="ts">
	import { m } from '#lib/paraglide/messages.js';
	import { loadWidth, PRESETS, saveWidth } from '../inbox/list-width';
	import { theme, type Density, type Mode, type Palette } from '../theme/theme.svelte';
	import { RadioGroup } from '../ui';
	import Section from './Section.svelte';

	const modes = $derived<{ value: Mode; label: string }[]>([
		{ value: 'light', label: m.settings_mode_light() },
		{ value: 'dark', label: m.settings_mode_dark() },
		{ value: 'device', label: m.settings_mode_device() }
	]);
	const palettes = $derived<{ value: Palette; label: string }[]>([
		{ value: 'highlighter', label: m.settings_palette_highlighter() },
		{ value: 'ledger', label: m.settings_palette_ledger() },
		{ value: 'indigo', label: m.settings_palette_indigo() }
	]);
	const densities = $derived<{ value: Density; label: string }[]>([
		{ value: 'airy', label: m.settings_density_airy() },
		{ value: 'compact', label: m.settings_density_compact() }
	]);

	/** The same stored width as the separator of the inbox moves. */
	let listWidth = $state(loadWidth());
	type Preset = keyof typeof PRESETS;
	const widths = $derived<{ value: Preset; label: string }[]>([
		{ value: 'narrow', label: m.settings_list_narrow() },
		{ value: 'usual', label: m.settings_list_usual() },
		{ value: 'wide', label: m.settings_list_wide() }
	]);
	/** None once it was set by hand. */
	const preset = $derived(
		widths.find(({ value }) => PRESETS[value] === listWidth)?.value ?? ('' as Preset)
	);

	function setWidth(value: Preset) {
		listWidth = PRESETS[value];
		saveWidth(listWidth);
	}
</script>

<Section title={m.settings_appearance()}>
	<p>{m.settings_appearance_scope()}</p>
	<div class="choices">
		<RadioGroup
			label={m.settings_mode()}
			value={theme.appearance.mode}
			options={modes}
			onchange={(mode: Mode) => theme.set({ mode })}
		/>
		<RadioGroup
			label={m.settings_palette()}
			value={theme.appearance.palette}
			options={palettes}
			onchange={(palette: Palette) => theme.set({ palette })}
		>
			{#snippet preview(palette: Palette)}
				<!-- The attributes give this element the tokens of that palette. -->
				<span class="colours" data-palette={palette} data-mode={theme.resolvedMode}>
					<i class="bg"></i><i class="accent"></i><i class="hl"></i>
				</span>
			{/snippet}
		</RadioGroup>
		<RadioGroup
			label={m.settings_density()}
			value={theme.appearance.density}
			options={densities}
			onchange={(density: Density) => theme.set({ density })}
		/>
		<RadioGroup label={m.inbox_list_width()} value={preset} options={widths} onchange={setWidth} />
	</div>
</Section>

<style>
	p {
		margin-top: -0.625rem;
		color: var(--mute);
	}
	.choices {
		display: grid;
		gap: 1.25rem;
	}
	.colours {
		display: flex;
		overflow: hidden;
		width: 100%;
		height: 2.125rem;
		border: 1px solid var(--line);
		border-radius: 0.25rem;
	}
	i {
		flex: 1;
	}
	.bg {
		background: var(--bg);
	}
	.accent {
		background: var(--accent);
	}
	.hl {
		background: var(--hl);
	}
</style>

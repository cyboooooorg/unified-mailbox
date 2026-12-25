<script lang="ts">
	import { m } from '#lib/paraglide/messages.js';
	import { theme, type Density, type Mode, type Palette } from '../theme/theme.svelte';
	import { RadioGroup } from '../ui';
	import Section from './Section.svelte';

	const modes = $derived<{ value: Mode; label: string }[]>([
		{ value: 'device', label: m.settings_mode_device() },
		{ value: 'light', label: m.settings_mode_light() },
		{ value: 'dark', label: m.settings_mode_dark() }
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
</script>

<Section title={m.settings_appearance()}>
	<p>{m.settings_appearance_scope()}</p>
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
	/>
	<RadioGroup
		label={m.settings_density()}
		value={theme.appearance.density}
		options={densities}
		onchange={(density: Density) => theme.set({ density })}
	/>
</Section>

<style>
	p {
		color: var(--mute);
	}
</style>

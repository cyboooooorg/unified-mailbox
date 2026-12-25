<script lang="ts">
	import { m } from '#lib/paraglide/messages.js';
	import type { components } from '../api/schema';
	import type { StreamState } from '../events/stream';
	import { formatNumber } from '../i18n/format';
	import { healthLabel } from '../i18n/health';
	import { jobKindLabel } from '../i18n/job-kind';
	import { locale } from '../i18n/locale.svelte';
	import type { Loaded } from '../status/sync';
	import { ErrorMessage } from '../ui';
	import Section from './Section.svelte';

	interface Props {
		health: components['schemas']['HealthDto'] | null;
		healthFailed: boolean;
		jobs: Loaded<components['schemas']['JobDto'][]>;
		stream: StreamState;
	}

	let { health, healthFailed, jobs, stream }: Props = $props();

	const STREAM_LABELS: Record<StreamState, () => string> = {
		connecting: m.status_stream_connecting,
		connected: m.status_stream_connected,
		reconnecting: m.status_stream_reconnecting,
		stopped: m.status_stream_stopped
	};
</script>

<Section title={m.settings_system()}>
	<dl>
		<div>
			<dt>{m.status_server_heading()}</dt>
			<dd>
				{#if healthFailed}
					<ErrorMessage alert={false}>{m.status_unreachable()}</ErrorMessage>
				{:else if health}
					{m.status_server_line({ status: healthLabel(health.status), version: health.version })}
				{:else}
					{m.status_loading()}
				{/if}
			</dd>
		</div>
		<div>
			<dt>{m.status_stream_heading()}</dt>
			<dd>{STREAM_LABELS[stream]()}</dd>
		</div>
		<div>
			<dt>{m.status_jobs_heading()}</dt>
			{#if jobs.failed}
				<dd><ErrorMessage alert={false}>{m.status_unreachable()}</ErrorMessage></dd>
			{:else if jobs.data}
				{#each jobs.data as job (job.id)}
					<dd>
						{#if job.total === null}
							{m.status_job_progress_open({
								kind: jobKindLabel(job.kind),
								done: formatNumber(job.done, locale.current)
							})}
						{:else}
							{m.status_job_progress({
								kind: jobKindLabel(job.kind),
								done: formatNumber(job.done, locale.current),
								total: formatNumber(job.total, locale.current)
							})}
						{/if}
						{#if job.failed > 0}
							{m.status_job_failed({
								count: job.failed,
								countText: formatNumber(job.failed, locale.current)
							})}
						{/if}
					</dd>
				{:else}
					<dd>{m.status_jobs_none()}</dd>
				{/each}
			{:else}
				<dd>{m.status_loading()}</dd>
			{/if}
		</div>
	</dl>
</Section>

<style>
	dl {
		margin: 0;
	}
	/* The table of facts of the reader: the name in --mute, then the value. */
	div {
		display: grid;
		grid-template-columns: 11rem minmax(0, 1fr);
		gap: 0 1.125rem;
		padding: calc(var(--row-y) / 2) 0;
	}
	div:first-child {
		padding-top: 0;
	}
	div:last-child {
		padding-bottom: 0;
	}
	dt {
		grid-row: 1 / span 99;
		color: var(--mute);
	}
	@media (max-width: 599.98px) {
		div {
			grid-template-columns: minmax(0, 1fr);
		}
		dt {
			grid-row: auto;
		}
	}
	dd {
		margin: 0;
		overflow-wrap: anywhere;
	}
</style>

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
	/* As the devices: the name on the left, what is true of it on the right. */
	div {
		display: flex;
		flex-wrap: wrap;
		align-items: baseline;
		gap: 0 1rem;
		padding: var(--row-y) 0;
	}
	div:first-child {
		padding-top: 0;
	}
	div:last-child {
		padding-bottom: 0;
	}
	div + div {
		border-top: 1px solid var(--line);
	}
	dt {
		flex: 1;
		font-weight: 600;
	}
	/* Several jobs: each on its line, under the name. */
	dd + dd,
	dd:not(:last-child) {
		flex-basis: 100%;
	}
	dd {
		margin: 0;
		color: var(--mute);
		overflow-wrap: anywhere;
	}
</style>

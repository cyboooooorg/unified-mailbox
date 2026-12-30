<script lang="ts">
	import { onDestroy, tick } from 'svelte';
	import { afterNavigate, goto } from '$app/navigation';
	import { page } from '$app/state';
	import { m } from '#lib/paraglide/messages.js';
	import { api } from '../../../lib/api/app';
	import { describeError, errorMessage, genericError } from '../../../lib/api/errors';
	import type { components } from '../../../lib/api/schema';
	import { isolated, withoutBidi } from '../../../lib/i18n/bidi';
	import { formatNumber } from '../../../lib/i18n/format';
	import { locale } from '../../../lib/i18n/locale.svelte';
	import { tagSearch } from '../../../lib/inbox/filters';
	import { defaultDescription, tagName } from '../../../lib/inbox/names';
	import PageTitle from '../../../lib/nav/PageTitle.svelte';
	import {
		DESCRIPTION_CHARS,
		firstUnusedColor,
		NAME_CHARS,
		nameRefused,
		TAG_COLORS,
		textsToSend
	} from '../../../lib/settings/tags';
	import {
		Button,
		ColorChoice,
		Dialog,
		ErrorMessage,
		messages,
		Select,
		TextArea,
		TextField
	} from '../../../lib/ui';

	type Tag = components['schemas']['TagDto'];

	/** The tag to edit; `null` for a new one. */
	const key = page.url.searchParams.get('key');

	let status = $state<'loading' | 'ready' | 'missing' | 'unreachable'>('loading');
	let tags = $state<Tag[]>([]);
	/** As the page opened it: what is typed does not follow the server. */
	let tag = $state<Tag | null>(null);
	let name = $state('');
	let description = $state('');
	let color = $state('');
	let opened = { name: '', description: '' };
	let nameError = $state<string | null>(null);
	let descriptionError = $state<string | null>(null);
	let error = $state<string | null>(null);
	let busy = $state(false);
	let form = $state<HTMLFormElement>();

	// An answer must not move someone who left.
	const left = new AbortController();
	onDestroy(() => left.abort());

	async function fetchTags(): Promise<Tag[] | null> {
		try {
			return (await api.GET('/api/v1/tags', { signal: left.signal })).data ?? null;
		} catch {
			return null;
		}
	}

	async function load() {
		status = 'loading';
		const data = await fetchTags();
		if (!data) return void (status = 'unreachable');
		tags = data;
		if (key === null) {
			color = firstUnusedColor(data);
		} else {
			tag = data.find((one) => one.key === key) ?? null;
			if (!tag) return void (status = 'missing');
			name = tag.name ?? tagName(tag.key, []);
			description = tag.description ?? defaultDescription(tag.key);
			color = tag.color;
			opened = { name, description };
		}
		status = 'ready';
	}
	void load();

	/** Whether the entry before this one in the history is Settings. */
	let cameFromSettings = false;
	afterNavigate((navigation) => {
		cameFromSettings =
			navigation.from?.url.pathname === '/settings' &&
			// Reached with Back, the entry before is another one.
			(navigation.type !== 'popstate' || navigation.delta > 0);
	});

	let leaving = false;

	/** Leaves the page of a tag without a trace in the history where it can. */
	function leave() {
		if (leaving) return;
		leaving = true;
		if (cameFromSettings) return history.back();
		// eslint-disable-next-line svelte/no-navigation-without-resolve
		return goto('/settings#tags', { replace: true });
	}

	async function focusRefused() {
		await tick();
		form?.querySelector<HTMLElement>('[aria-invalid="true"]')?.focus();
	}

	function restore() {
		if (!tag) return;
		name = tagName(tag.key, []);
		description = defaultDescription(tag.key);
		nameError = descriptionError = null;
	}

	async function save() {
		if (busy || leaving) return;
		error = null;
		const texts = textsToSend(tag, { name, description }, opened);
		nameError = !name.trim()
			? m.tags_name_empty()
			: nameRefused(tag, texts.name, opened.name, tags)
				? errorMessage('tag_name_taken')
				: null;
		descriptionError = description.trim() ? null : m.tags_description_empty();
		if (nameError || descriptionError) return void focusRefused();
		busy = true;
		try {
			const {
				data,
				error: failure,
				response
			} = key === null
				? await api.POST('/api/v1/tags', {
						body: { name: name.trim(), description: description.trim(), color },
						signal: left.signal
					})
				: await api.PUT('/api/v1/tags/{key}', {
						params: { path: { key } },
						body: { ...texts, color },
						signal: left.signal
					});
			if (left.signal.aborted) return;
			if (data) {
				messages.show(key === null ? m.tags_created() : m.tags_saved());
				await leave();
			} else if (failure?.error?.code === 'tag_name_taken') {
				nameError = errorMessage('tag_name_taken');
				void focusRefused();
			} else error = response.status === 404 ? m.tags_missing() : describeError(failure);
		} catch {
			if (!left.signal.aborted) error = genericError();
		} finally {
			busy = false;
		}
	}

	function submit(event: SubmitEvent) {
		event.preventDefault();
		void save();
	}

	/** As the server has them now, which the fields do not follow. */
	const current = $derived(tags.find((one) => one.key === key));
	const count = $derived(current?.mail_count ?? 0);
	// Deleted elsewhere, it keeps the name the page opened it with.
	const shownName = $derived.by(() => {
		const known = current ?? tag;
		return key === null ? '' : tagName(key, known ? [known] : []);
	});

	let asked = $state(false);
	let moveTo = $state('');
	let deleteError = $state<string | null>(null);
	let checking = $state(false);
	// Spam would mark good mails as unwanted.
	const targets = $derived([
		{ value: '', label: m.filters_untagged() },
		...tags
			.filter((one) => one.key !== key && one.key !== 'spam')
			.map((one) => ({ value: one.key, label: withoutBidi(tagName(one.key, tags)) }))
	]);

	/** The counts and the other tags may have changed since the page opened. */
	async function refresh() {
		checking = true;
		const data = await fetchTags();
		if (data) tags = data;
		checking = false;
	}

	function ask() {
		moveTo = '';
		deleteError = null;
		asked = true;
		void refresh();
	}

	/** In the dialog, or under the form when it was closed meanwhile. */
	function fail(text: string) {
		if (asked) deleteError = text;
		else error = text;
	}

	async function remove() {
		if (busy || key === null) return;
		busy = true;
		deleteError = null;
		const deleted = shownName;
		try {
			const { error: failure, response } = await api.DELETE('/api/v1/tags/{key}', {
				params: { path: { key }, query: count > 0 && moveTo ? { move_to: moveTo } : {} },
				signal: left.signal
			});
			if (left.signal.aborted) return;
			// 404: another device already did it.
			if (response.status === 204 || response.status === 404) {
				asked = false;
				messages.show(m.tags_deleted({ name: isolated(deleted) }));
				await leave();
			} else if (response.status === 422 && moveTo) {
				moveTo = '';
				fail(m.tags_delete_target_gone());
				await refresh();
			} else fail(describeError(failure));
		} catch {
			if (!left.signal.aborted) fail(genericError());
		} finally {
			busy = false;
		}
	}

	const title = $derived(key === null ? m.tags_new() : m.tags_edit());
</script>

<PageTitle {title} />

<main>
	<h1>{title}</h1>
	{#if status === 'loading'}
		<p>{m.status_loading()}</p>
	{:else if status !== 'ready'}
		<ErrorMessage>
			{status === 'missing' ? m.tags_missing() : m.status_unreachable()}
		</ErrorMessage>
		<div class="buttons">
			<Button onclick={leave}>{m.tags_back()}</Button>
			{#if status === 'unreachable'}
				<Button variant="primary" onclick={load}>{m.inbox_retry()}</Button>
			{/if}
		</div>
	{:else}
		<form onsubmit={submit} bind:this={form}>
			<div class="field">
				<TextField
					label={m.tags_name()}
					bind:value={name}
					maxlength={NAME_CHARS}
					autocomplete="off"
					aria-required="true"
					aria-invalid={nameError ? 'true' : undefined}
					aria-describedby={nameError ? 'name-error' : undefined}
					oninput={() => (nameError = null)}
				/>
				{#if nameError}
					<div id="name-error"><ErrorMessage>{nameError}</ErrorMessage></div>
				{/if}
				{#if key !== null}
					<p class="help">{m.tags_label_kept({ key })}</p>
				{/if}
			</div>
			<div class="field">
				<TextArea
					label={m.tags_description()}
					bind:value={description}
					maxlength={DESCRIPTION_CHARS}
					aria-required="true"
					aria-invalid={descriptionError ? 'true' : undefined}
					aria-describedby={descriptionError ? 'description-error' : undefined}
					oninput={() => (descriptionError = null)}
				/>
				{#if descriptionError}
					<div id="description-error">
						<ErrorMessage alert={!nameError}>{descriptionError}</ErrorMessage>
					</div>
				{/if}
			</div>
			{#if tag?.is_default && (tag.name !== null || tag.description !== null)}
				<div><Button onclick={restore}>{m.tags_originals()}</Button></div>
			{/if}
			<ColorChoice
				label={m.tags_color()}
				bind:value={color}
				colors={TAG_COLORS.map((one) => ({ value: one.value, label: one.name() }))}
				otherLabel={m.tags_color_other()}
				pickLabel={m.tags_color_pick()}
			/>
			{#if key !== null && count > 0}
				<p>
					<!-- eslint-disable-next-line svelte/no-navigation-without-resolve -->
					<a href="/inbox{tagSearch(key)}">
						{count === 1
							? m.tags_see_mails_one()
							: m.tags_see_mails({ count: formatNumber(count, locale.current) })}
					</a>
				</p>
			{/if}
			{#if error}
				<ErrorMessage>{error}</ErrorMessage>
			{/if}
			<div class="buttons">
				<Button onclick={leave}>{m.action_cancel()}</Button>
				<Button type="submit" variant="primary" disabled={busy}>
					{key === null ? m.tags_create() : m.tags_save()}
				</Button>
			</div>
		</form>
		{#if tag}
			<div class="delete">
				{#if tag.deletable}
					<Button onclick={ask}>{m.tags_delete()}</Button>
				{:else}
					<p class="help">{m.tags_protected()}</p>
				{/if}
			</div>
		{/if}
	{/if}
</main>

<Dialog
	bind:open={asked}
	title={m.tags_delete_title({ name: isolated(shownName) })}
	description={m.tags_delete_text()}
>
	{#if count > 0}
		<Select
			label={count === 1
				? m.tags_delete_move_one()
				: m.tags_delete_move({ count: formatNumber(count, locale.current) })}
			value={moveTo}
			options={targets}
			onchange={(next: string) => {
				moveTo = next;
			}}
		/>
		<p class="help">{m.tags_delete_label()}</p>
	{/if}
	{#if key === 'important'}
		<ErrorMessage alert={false}>{m.tags_delete_important()}</ErrorMessage>
	{/if}
	{#if deleteError}
		<ErrorMessage>{deleteError}</ErrorMessage>
	{/if}
	{#snippet actions()}
		<Button onclick={() => (asked = false)}>{m.action_cancel()}</Button>
		<Button variant="primary" disabled={busy || checking} onclick={remove}>
			{m.tags_delete_confirm()}
		</Button>
	{/snippet}
</Dialog>

<style>
	main {
		display: grid;
		gap: 1.25rem;
		width: 100%;
		max-width: 40rem;
		margin: 0 auto;
		padding: 1.75rem 1.125rem;
	}
	form {
		display: grid;
		gap: 1.25rem;
		min-width: 0;
	}
	.field {
		display: grid;
		gap: 0.375rem;
		min-width: 0;
	}
	.help {
		color: var(--mute);
		overflow-wrap: anywhere;
	}
	a {
		display: inline-block;
		min-height: var(--control);
		align-content: center;
		color: inherit;
	}
	.buttons {
		display: flex;
		flex-wrap: wrap;
		justify-content: flex-end;
		gap: 0.5rem;
	}
	.delete {
		display: grid;
		justify-items: start;
		padding-top: 1.25rem;
		border-top: 1px solid var(--line);
	}
	/* A thumb reaches them anywhere. */
	@media (max-width: 599.98px) {
		.buttons > :global(button) {
			flex: 1;
		}
		.delete {
			justify-items: stretch;
		}
	}
</style>

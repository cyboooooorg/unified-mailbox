<!-- "Archive all" beside a sender: it asks first, with the number of mails. -->
<script lang="ts">
	import { m } from '#lib/paraglide/messages.js';
	import { api } from '../api/app';
	import { withoutBidi } from '../i18n/bidi';
	import { formatNumber } from '../i18n/format';
	import { locale } from '../i18n/locale.svelte';
	import { moveEnd, startUndo } from '../moves/jobs';
	import { endText, movedText, undoText } from '../moves/moves';
	import { Button, Dialog, messages } from '../ui';

	interface Props {
		address: string;
	}

	let { address }: Props = $props();

	/** The address, not the name: anybody can take a name. */
	const name = $derived(withoutBidi(address));

	let open = $state(false);
	let count = $state(0);
	let busy = $state(false);

	async function ask() {
		// Not `disabled`, which would drop the focus the dialog gives back.
		if (busy) return;
		busy = true;
		const query = { sender: address };
		const answer = await api
			.GET('/api/v1/mails/archive-sender', { params: { query } })
			.catch(() => null);
		busy = false;
		if (!answer?.data) messages.show(m.archive_all_failed());
		else if (answer.data.count === 0) messages.show(m.archive_all_none());
		else {
			count = answer.data.count;
			open = true;
		}
	}

	async function archive() {
		open = false;
		const answer = await api
			.POST('/api/v1/mails/archive-sender', { body: { sender: address } })
			.catch(() => null);
		const job = answer?.data?.job_id;
		if (job === undefined) return messages.show(m.archive_all_failed());
		// What was announced: the end of the job corrects it.
		const asked = count;
		let undone = false;
		const undo = async () => {
			undone = true;
			const id = await startUndo(job).catch(() => null);
			const end = id === null ? null : await moveEnd(id).catch(() => null);
			const failed = id === null ? asked : end ? end.failed + end.skipped : 0;
			const unsure = id !== null && !end;
			messages.follow(undoText({ failed, unsure }), { minor: failed === 0 && !unsure });
		};
		const of = messages.show(movedText('archive', asked), { undo: () => void undo() });
		const end = await moveEnd(job).catch(() => null);
		if (undone) return;
		const text = endText('archive', asked, { failed: end?.failed ?? 0, unsure: !end });
		const some = !end || end.failed < asked;
		if (text !== null) messages.follow(text, { of, undo: some ? () => void undo() : undefined });
	}
</script>

<Button compact aria-disabled={busy} aria-label={m.archive_all_of({ name })} onclick={ask}>
	{m.archive_all()}
</Button>
<Dialog
	bind:open
	title={m.archive_all_title({ name })}
	description="{count === 1
		? m.archive_all_one()
		: m.archive_all_many({ count: formatNumber(count, locale.current) })} {m.archive_all_locked()}"
>
	{#snippet actions()}
		<Button onclick={() => (open = false)}>{m.action_cancel()}</Button>
		<Button variant="primary" onclick={archive}>{m.archive_all()}</Button>
	{/snippet}
</Dialog>

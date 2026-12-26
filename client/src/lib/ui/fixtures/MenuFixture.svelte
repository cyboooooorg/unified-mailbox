<!-- For the tests: a menu whose item asks first, and a dialog that holds a menu. -->
<script lang="ts">
	import { Button, Dialog, Menu } from '../index';

	interface Props {
		onselect?: () => void;
	}

	let { onselect = () => {} }: Props = $props();

	let open = $state(false);
</script>

<Menu
	label="More actions"
	items={[
		{ label: 'Move to inbox', onselect: () => {} },
		{ label: 'Confirm spam', onselect: () => (open = true) }
	]}
/>
<Dialog bind:open title="Move to the trash?">
	<Menu label="Folder" items={[{ label: 'Archive', onselect }]} />
	{#snippet actions()}
		<Button onclick={() => (open = false)}>Cancel</Button>
	{/snippet}
</Dialog>

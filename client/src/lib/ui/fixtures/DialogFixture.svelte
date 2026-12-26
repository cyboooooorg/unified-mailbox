<!-- For the tests: a page long enough to scroll, and a dialog opened by a button. -->
<script lang="ts">
	import { Button, Dialog } from '../index';

	let open = $state(false);
</script>

<Button onclick={() => (open = true)}>Remove</Button>
<Dialog bind:open title="Remove the account?" description="Its mail stays on the server.">
	{#snippet actions()}
		<Button onclick={() => (open = false)}>Cancel</Button>
		<Button variant="primary" onclick={() => (open = false)}>Confirm</Button>
	{/snippet}
</Dialog>
<div class="tall"></div>

<style>
	.tall {
		height: 200vh;
	}
</style>

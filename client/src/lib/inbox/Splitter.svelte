<!-- The line between the list and the mail, moved with the pointer or the keys. -->
<script lang="ts">
	import { m } from '#lib/paraglide/messages.js';
	import { WIDTH } from './list-width';

	interface Props {
		/** The width of what is on its left, and the most it may take. */
		width: number;
		max: number;
		/** The id of what it resizes. */
		controls: string;
		/** A width asked for, which may be out of the limits. */
		onresize: (width: number) => void;
	}

	let { width, max, controls, onresize }: Props = $props();

	const STEP = 16;
	/** Where the pointer took it, while it holds it. */
	let held: { x: number; width: number } | null = null;

	function onpointerdown(event: PointerEvent & { currentTarget: HTMLElement }) {
		if (event.button !== 0) return;
		// No text is selected on the way, and the moves come here from anywhere.
		event.preventDefault();
		event.currentTarget.focus();
		event.currentTarget.setPointerCapture(event.pointerId);
		held = { x: event.clientX, width };
	}

	function onkeydown(event: KeyboardEvent) {
		if (event.ctrlKey || event.metaKey || event.altKey) return;
		const asked: Record<string, number> = {
			ArrowLeft: width - STEP,
			ArrowRight: width + STEP,
			Home: WIDTH.min,
			End: max
		};
		if (!Object.hasOwn(asked, event.key)) return;
		event.preventDefault();
		onresize(asked[event.key]);
	}
</script>

<!-- A separator that takes the focus is a control, as ARIA has it. -->
<!-- svelte-ignore a11y_no_noninteractive_tabindex, a11y_no_noninteractive_element_interactions -->
<div
	role="separator"
	tabindex="0"
	aria-label={m.inbox_list_width()}
	aria-orientation="vertical"
	aria-valuenow={width}
	aria-valuemin={WIDTH.min}
	aria-valuemax={max}
	aria-controls={controls}
	{onpointerdown}
	onpointermove={(event) => {
		if (held) onresize(held.width + event.clientX - held.x);
	}}
	onlostpointercapture={() => (held = null)}
	ondblclick={() => onresize(WIDTH.usual)}
	{onkeydown}
></div>

<style>
	/*
	 * A line of 1 px, with a target of 24 px that reaches over the pane on its right
	 * only: on the left is the scroll bar of the list.
	 */
	div {
		position: relative;
		z-index: 5;
		width: 1.5rem;
		margin-right: calc(1px - 1.5rem);
		cursor: col-resize;
		touch-action: none;
	}
	div::before {
		content: '';
		position: absolute;
		inset: 0 auto 0 0;
		width: 1px;
		background: var(--line);
	}
	div:active::before,
	div:focus-visible::before {
		width: 2px;
		background: var(--accent);
	}
	div:focus-visible {
		outline: none;
	}
	@media (hover: hover) {
		div:hover::before {
			width: 2px;
			background: var(--accent);
		}
	}
</style>

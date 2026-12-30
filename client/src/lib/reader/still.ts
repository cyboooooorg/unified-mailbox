/** Keeps what is read in place while something is added above it. */
import { tick } from 'svelte';

function scroller(from: HTMLElement): Element {
	for (let one = from.parentElement; one && one !== document.body; one = one.parentElement) {
		if (/auto|scroll/.test(getComputedStyle(one).overflowY)) return one;
	}
	return document.scrollingElement!;
}

/**
 * Call it before the change, with the element that follows what is added. Nothing is kept
 * when the page is at its top: the addition then shows.
 *
 * The browsers do it by themselves only when all that is above has left the screen.
 */
export async function keepStill(next: HTMLElement): Promise<void> {
	const box = scroller(next);
	if (box.scrollTop <= 0) return;
	const { style } = box as HTMLElement;
	const top = next.getBoundingClientRect().top;
	// Once is enough.
	style.overflowAnchor = 'none';
	await tick();
	box.scrollTop += next.getBoundingClientRect().top - top;
	requestAnimationFrame(() => (style.overflowAnchor = ''));
}

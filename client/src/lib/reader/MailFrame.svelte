<!--
	The document of a mail, from the address the server gave: never `srcdoc` nor HTML of our
	own. No script runs in it; `allow-same-origin` lets us measure it, and hear its keys.
-->
<script lang="ts">
	import { m } from '#lib/paraglide/messages.js';
	import { createPacer } from './pace';

	interface Props {
		source: string;
		title: string;
		/** A key pressed inside the mail. */
		onkey: (event: KeyboardEvent) => void;
		/** A click on a link of the mail, with its real address. */
		onlink: (url: string) => void;
		/** The address gave no document. */
		onfail: () => void;
	}

	let { source, title, onkey, onlink, onfail }: Props = $props();

	/** A wide mail is scaled down to this at the least, then scrolls sideways. */
	const MIN_SCALE = 0.6;
	/** By then a document has started to arrive, or none will. */
	const LOAD_MS = 10_000;

	/** The head the server writes, which an error page of the browser does not have. */
	const isDocument = (document: Document | null) =>
		document?.querySelector('head > meta[charset] + style') != null;
	let shown = $state(false);

	function follow(frame: HTMLIFrameElement) {
		const sizer = frame.parentElement!;
		const space = sizer.parentElement!;
		/** The document it was sized for: images and widths change it. */
		let inside: Document | null = null;
		let observer: ResizeObserver | null = null;

		function measure() {
			const root = inside?.documentElement;
			const available = space.clientWidth;
			if (!root || !inside?.body || available === 0) return;
			// The sizer keeps its size meanwhile: the pane does not scroll.
			frame.style.width = `${available}px`;
			// As tall as the content, not as the frame: a mail may ask for 100 % of it.
			frame.style.height = '0';
			let width = available;
			if (root.scrollWidth > available) {
				frame.style.width = `${root.scrollWidth}px`;
				width = root.scrollWidth;
			}
			const height = root.scrollHeight;
			const scale = Math.max(MIN_SCALE, Math.min(1, available / width));
			frame.style.width = `${width}px`;
			frame.style.height = `${height}px`;
			frame.style.transform = scale < 1 ? `scale(${scale})` : '';
			sizer.style.width = `${Math.floor(width * scale)}px`;
			sizer.style.height = `${Math.ceil(height * scale)}px`;
		}
		const pacer = createPacer(measure);
		const later = () => pacer.ask();
		const late = setTimeout(() => {
			if (isDocument(frame.contentDocument)) onload();
			else onfail();
		}, LOAD_MS);

		function onload() {
			const document = frame.contentDocument;
			// Before the address answers.
			if (document?.URL === 'about:blank') return;
			clearTimeout(late);
			if (!isDocument(document) || !document?.body) {
				onfail();
				return;
			}
			if (inside === document) {
				later();
				return;
			}
			inside = document;
			for (const element of [document.documentElement, document.body]) {
				element.style.setProperty('height', 'auto', 'important');
			}
			document.addEventListener('keydown', (event) => onkey(event));
			document.addEventListener('click', (event) => {
				// Of another window: no `instanceof` here.
				const link = (event.target as Element).closest?.('a[title]');
				if (!link) return;
				event.preventDefault();
				onlink(link.getAttribute('title')!);
			});
			document.addEventListener('load', later, true);
			document.addEventListener('error', later, true);
			observer?.disconnect();
			observer = new ResizeObserver(later);
			observer.observe(space);
			observer.observe(document.body);
			measure();
			shown = true;
		}

		frame.addEventListener('load', onload);
		return () => {
			frame.removeEventListener('load', onload);
			clearTimeout(late);
			pacer.stop();
			observer?.disconnect();
			shown = false;
		};
	}
</script>

{#if !shown}<p class="loading">{m.reader_loading()}</p>{/if}
<!-- A new frame for a new address: changing the address would add to the history. -->
{#key source}
	<div class="space" class:shown>
		<div class="sizer">
			<iframe {@attach follow} sandbox="allow-same-origin" src={source} {title}></iframe>
		</div>
	</div>
{/key}

<style>
	.space {
		overflow: auto hidden;
		border-radius: var(--radius);
		visibility: hidden;
	}
	.shown {
		visibility: visible;
	}
	.sizer {
		overflow: hidden;
	}
	/* White in every mode: a mail keeps its own colours. */
	iframe {
		display: block;
		width: 100%;
		height: 0;
		border: 0;
		background: #fff;
		color-scheme: light;
		transform-origin: 0 0;
	}
	.loading {
		color: var(--mute);
	}
</style>

/**
 * Runs `run` when asked: at the next frame for the first seconds, while a mail settles,
 * then every `gap` at most. No mail makes the app lay it out at every frame.
 */
export function createPacer(run: () => void, { settling = 3000, gap = 250, frame = 16 } = {}) {
	const started = Date.now();
	let last = -Infinity;
	let timer: ReturnType<typeof setTimeout> | undefined;

	return {
		ask(): void {
			if (timer !== undefined) return;
			const now = Date.now();
			const wait = now - started < settling ? frame : Math.max(frame, last + gap - now);
			timer = setTimeout(() => {
				timer = undefined;
				last = Date.now();
				run();
			}, wait);
		},
		stop(): void {
			clearTimeout(timer);
			timer = undefined;
		}
	};
}

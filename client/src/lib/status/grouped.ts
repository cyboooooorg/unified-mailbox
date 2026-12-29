/** How long the changes that come together wait for each other, in ms. */
export const GROUP_MS = 800;

/** Runs once for the calls of the same 800 ms. */
export function grouped(run: () => void) {
	let timer: ReturnType<typeof setTimeout> | undefined;
	return {
		soon: (): void => {
			timer ??= setTimeout(() => {
				timer = undefined;
				run();
			}, GROUP_MS);
		},
		stop: (): void => {
			clearTimeout(timer);
			timer = undefined;
		}
	};
}

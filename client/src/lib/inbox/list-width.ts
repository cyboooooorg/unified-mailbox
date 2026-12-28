/** The width of the list beside the open mail, in pixels, kept on this device. */
export const WIDTH = { usual: 410, min: 320 };

/** The choices of the settings, for who cannot drag. A window too narrow gives less. */
export const PRESETS = { narrow: WIDTH.min, usual: WIDTH.usual, wide: 560 };

const KEY = 'unified-mailbox.list-width';

/** Between the least width and half of the window. */
export function clampWidth(width: number, window: number): number {
	return Math.max(WIDTH.min, Math.min(Math.round(width), Math.floor(window / 2)));
}

/** The width chosen here; the usual one when there is none or it cannot be read. */
export function loadWidth(): number {
	try {
		const width = Number(localStorage.getItem(KEY));
		return Number.isFinite(width) && width > 0 ? width : WIDTH.usual;
	} catch {
		return WIDTH.usual;
	}
}

export function saveWidth(width: number): void {
	try {
		localStorage.setItem(KEY, String(width));
	} catch {
		// Without storage, the width holds until the page is left.
	}
}

import { m } from '#lib/paraglide/messages.js';

const MAX_LENGTH = 64;

// Order matters: Edge and Opera also say Chrome, and Chrome also says Safari.
const BROWSERS: readonly [RegExp, string][] = [
	[/Edg(?:e|A|iOS)?\//, 'Edge'],
	[/OPR\/|Opera/, 'Opera'],
	[/Firefox\/|FxiOS\//, 'Firefox'],
	[/Chrome\/|CriOS\//, 'Chrome'],
	[/Safari\//, 'Safari']
];

// Order matters: an iPhone says "like Mac OS X", Android says "Linux".
const SYSTEMS: readonly [RegExp, string][] = [
	[/iPhone/, 'iPhone'],
	[/iPad/, 'iPad'],
	[/Android/, 'Android'],
	[/Windows/, 'Windows'],
	[/Mac OS X|Macintosh/, 'macOS'],
	[/CrOS/, 'ChromeOS'],
	[/Linux|X11/, 'Linux']
];

/**
 * A name for this browser, such as "Firefox on Linux", in the language of the app,
 * to prefill the pairing form. Built from the fixed names above, so it is always a valid name.
 */
export function suggestDeviceName(userAgent: string): string {
	const browser = BROWSERS.find(([pattern]) => pattern.test(userAgent))?.[1];
	if (!browser) return m.pair_name_unknown();
	const system = SYSTEMS.find(([pattern]) => pattern.test(userAgent))?.[1];
	return system ? m.pair_name_suggested({ browser, system }) : browser;
}

/** The server's rule (`PairingRequest`): trimmed, 1 to 64 characters, no control character.
 * Answers what is wrong, in the language of the app. */
export function validateDeviceName(name: string): string | null {
	const trimmed = name.trim();
	if (trimmed === '') return m.pair_name_empty();
	if ([...trimmed].length > MAX_LENGTH) return m.pair_name_too_long();
	if (/\p{Cc}/u.test(trimmed)) return m.pair_name_control();
	return null;
}

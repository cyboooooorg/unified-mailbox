// The appearance of the app: the only code that reads, applies and stores it.
//
// Loaded by app.html as a classic script, so that it runs before the first
// paint. The app talks to it through src/lib/theme/theme.svelte.ts, and
// src/app.d.ts holds its type.
(() => {
	const KEY = 'unified-mailbox.appearance';
	// The --bg of src/lib/ui/tokens.css, for what is painted before the stylesheet
	// arrives and for the browser's own bars. tokens.test.ts compares the two.
	const BACKGROUNDS = {
		highlighter: { light: '#ffffff', dark: '#17171a' },
		ledger: { light: '#ffffff', dark: '#101614' },
		indigo: { light: '#ffffff', dark: '#14172c' }
	};
	// The first of each list is the default.
	const CHOICES = {
		mode: ['device', 'light', 'dark'],
		palette: Object.keys(BACKGROUNDS),
		density: ['airy', 'compact']
	};

	const root = document.documentElement;
	const deviceIsDark = matchMedia('(prefers-color-scheme: dark)');
	const listeners = new Set();
	let appearance = clean(read());

	function read() {
		try {
			return JSON.parse(localStorage.getItem(KEY));
		} catch {
			// Not JSON, or a browser that refuses the storage.
			return null;
		}
	}

	/** Keeps what is known, field by field, and takes the default for the rest. */
	function clean(value) {
		return Object.fromEntries(
			Object.entries(CHOICES).map(([field, choices]) => [
				field,
				choices.includes(value?.[field]) ? value[field] : choices[0]
			])
		);
	}

	function resolved() {
		if (appearance.mode !== 'device') return appearance.mode;
		return deviceIsDark.matches ? 'dark' : 'light';
	}

	function apply() {
		const mode = resolved();
		const background = BACKGROUNDS[appearance.palette][mode];
		root.dataset.palette = appearance.palette;
		root.dataset.mode = mode;
		root.dataset.density = appearance.density;
		root.style.colorScheme = mode;
		root.style.backgroundColor = background;
		let meta = document.querySelector('meta[name="theme-color"]');
		if (!meta) {
			meta = document.createElement('meta');
			meta.name = 'theme-color';
			document.head.append(meta);
		}
		meta.content = background;
		for (const run of listeners) run();
	}

	deviceIsDark.addEventListener('change', apply);
	// Another tab changed it. No key: the whole storage was emptied.
	addEventListener('storage', (event) => {
		if (event.key !== KEY && event.key !== null) return;
		appearance = clean(read());
		apply();
	});
	apply();

	window.unifiedMailboxTheme = {
		get: () => ({ ...appearance }),
		set(change) {
			appearance = clean({ ...appearance, ...change });
			try {
				localStorage.setItem(KEY, JSON.stringify(appearance));
			} catch {
				// The choice then lasts until the page is closed.
			}
			apply();
		},
		resolved,
		subscribe(run) {
			listeners.add(run);
			return () => listeners.delete(run);
		}
	};
})();

/** For the tests: runs `static/theme.js` again, as a page that opens does. */
export async function runThemeScript(): Promise<void> {
	const script = document.createElement('script');
	script.src = `/theme.js?${Math.random()}`;
	await new Promise((resolve, reject) => {
		script.onload = resolve;
		script.onerror = reject;
		document.head.append(script);
	});
	script.remove();
}

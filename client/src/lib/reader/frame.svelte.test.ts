import { beforeEach, describe, expect, it, vi } from 'vitest';
import { page as browser } from 'vitest/browser';
import { render } from 'vitest-browser-svelte';
import '../ui/tokens.css';
import '../ui/base.css';
import MailFrame from './MailFrame.svelte';

/** A document with the head the server writes, at an address of its own. */
const documentOf = (body: string) =>
	URL.createObjectURL(
		new Blob([`<!doctype html><meta charset="utf-8"><style>body{margin:0}</style><body>${body}`], {
			type: 'text/html'
		})
	);

const PICTURE =
	'data:image/svg+xml,<svg xmlns="http://www.w3.org/2000/svg" width="200" height="900"></svg>';

beforeEach(() => browser.viewport(360, 700));

async function show(body: string) {
	await render(MailFrame, {
		source: documentOf(body),
		title: 'Mail',
		onkey: vi.fn(),
		onlink: vi.fn(),
		onfail: vi.fn()
	});
	await expect.poll(() => document.querySelector('.space.shown')).not.toBeNull();
	const frame = document.querySelector('iframe')!;
	return { frame, inside: frame.contentDocument!, height: () => frame.offsetHeight };
}

describe('MailFrame', () => {
	it('shrinks with its document', async () => {
		const { height, inside } = await show(`<p>${'Invented words. '.repeat(300)}</p>`);
		const tall = height();
		await browser.viewport(1280, 700);
		await expect.poll(height).toBeLessThan(tall / 2);
		expect(height()).toBe(inside.documentElement.scrollHeight);
	});

	// Out of the flow, it changes no size that an observer watches.
	it('grows for an image that arrives late, without dimensions', async () => {
		const { height, inside } = await show(
			'<p>Before</p><img alt="" style="position:absolute;top:0">'
		);
		expect(height()).toBeLessThan(200);
		inside.querySelector('img')!.src = PICTURE;
		await expect.poll(height).toBeGreaterThanOrEqual(900);
	});
});

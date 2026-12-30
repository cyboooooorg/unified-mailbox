import { beforeEach, describe, expect, it, vi } from 'vitest';
import { render } from 'vitest-browser-svelte';
import type { components } from '../api/schema';
import { locale } from '../i18n/locale.svelte';
import { runThemeScript } from '../theme/script';
import '../ui/tokens.css';
import TagsSection from './TagsSection.svelte';

type Tag = components['schemas']['TagDto'];

const goto = vi.hoisted(() => vi.fn());
vi.mock('$app/navigation', () => ({ goto }));

const tag = (key: string, over: Partial<Tag> = {}): Tag => ({
	key,
	name: null,
	description: null,
	color: '#2f9e44',
	is_default: true,
	deletable: true,
	mail_count: 0,
	...over
});
const data = [
	tag('important', { mail_count: 128 }),
	tag('invoices', {
		name: 'In\u202evoices',
		description: 'Receipts, \u202eorders.',
		is_default: false,
		mail_count: 1
	})
];

beforeEach(async () => {
	goto.mockReset();
	locale.set('en');
	await runThemeScript();
});

const show = (tags: { data: Tag[] | null; failed: boolean }) => render(TagsSection, { tags });

describe('TagsSection', () => {
	it('lists the tags in the order given, each a link to its page', async () => {
		const screen = await show({ data, failed: false });
		await expect.element(screen.getByRole('heading', { name: 'Tags' })).toBeInTheDocument();
		await expect.element(screen.getByText(/one tag for each mail/)).toBeInTheDocument();
		const links = screen.getByRole('link').elements();
		expect(links.map((link) => link.getAttribute('href'))).toEqual([
			'/settings/tag?key=important',
			'/settings/tag?key=invoices'
		]);
		expect(links[0].textContent).toContain('Important');
		expect(links[0].textContent).toContain('128 mails');
		expect(links[0].textContent).toContain('Asks the recipient for an action');
		// Without the controls that would turn the line round.
		expect(links[1].textContent).toContain('Invoices');
		expect(links[1].textContent).toContain('1 mail');
		expect(links[1].textContent).toContain('Receipts, orders.');
		expect(links[1].textContent).not.toContain('\u202e');
		// The anchor the page of a tag comes back to.
		expect(document.getElementById('tags')?.contains(links[0])).toBe(true);
	});

	it('shows two lines of a long description at most', async () => {
		const long = tag('long', { name: 'Long', description: 'word '.repeat(100) });
		const screen = await show({ data: [long], failed: false });
		const text = screen
			.getByText(/word word/)
			.element()
			.closest('span')!;
		const size = parseFloat(getComputedStyle(text).fontSize);
		expect(text.getBoundingClientRect().height).toBeLessThan(size * 3.2);
	});

	/** This entry is marked first, so that coming back shows the section. */
	const opened = (path: string) =>
		vi.waitFor(() =>
			expect(goto.mock.calls).toEqual([
				['/settings#tags', { shallow: true, replace: true }],
				[path]
			])
		);

	it('leads to the page of a new tag', async () => {
		const screen = await show({ data, failed: false });
		await screen.getByRole('button', { name: 'New tag' }).click();
		await opened('/settings/tag');
	});

	it('marks its entry of the history before it opens a tag', async () => {
		const screen = await show({ data, failed: false });
		await screen.getByRole('link').first().click();
		await opened('/settings/tag?key=important');
	});

	it('leaves a press for a new tab to the browser', async () => {
		const screen = await show({ data, failed: false });
		await expect.element(screen.getByRole('link').first()).toBeInTheDocument();
		const link = screen.getByRole('link').elements()[0];
		let prevented: boolean | undefined;
		// After the component's own listener: it keeps the test where it is.
		const look = (event: Event) => {
			prevented = event.defaultPrevented;
			event.preventDefault();
		};
		window.addEventListener('click', look);
		link.dispatchEvent(new MouseEvent('click', { bubbles: true, cancelable: true, ctrlKey: true }));
		window.removeEventListener('click', look);
		expect(prevented).toBe(false);
		expect(goto).not.toHaveBeenCalled();
	});

	it('says that it is loading, then that the server cannot be reached', async () => {
		const screen = await show({ data: null, failed: false });
		await expect.element(screen.getByText('Loading…')).toBeInTheDocument();
		await screen.rerender({ tags: { data: null, failed: true } });
		await expect.element(screen.getByText('Server unreachable')).toBeInTheDocument();
		expect(screen.getByText('Loading…').elements()).toHaveLength(0);
		expect(screen.getByRole('button').elements()).toHaveLength(0);
	});

	it('keeps the list it had when a reload fails', async () => {
		const screen = await show({ data, failed: true });
		await expect.element(screen.getByText('Server unreachable')).toBeInTheDocument();
		expect(screen.getByRole('link').elements()).toHaveLength(2);
	});
});

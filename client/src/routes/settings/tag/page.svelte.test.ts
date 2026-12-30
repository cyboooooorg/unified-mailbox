import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { page, userEvent } from 'vitest/browser';
import { render } from 'vitest-browser-svelte';
import type { components } from '../../../lib/api/schema';
import { locale } from '../../../lib/i18n/locale.svelte';
import { runThemeScript } from '../../../lib/theme/script';
import { messages } from '../../../lib/ui';
import '../../../lib/ui/tokens.css';
import Page from './+page.svelte';

type Tag = components['schemas']['TagDto'];

const mocks = vi.hoisted(() => ({
	goto: vi.fn(),
	get: vi.fn(),
	post: vi.fn(),
	put: vi.fn(),
	del: vi.fn(),
	navigated: vi.fn(),
	page: { url: new URL('http://localhost/') }
}));
vi.mock('$app/navigation', () => ({
	goto: mocks.goto,
	afterNavigate: (callback: (navigation: unknown) => void) =>
		mocks.navigated.mockImplementation(callback)
}));
vi.mock('$app/state', () => ({ page: mocks.page }));
vi.mock('../../../lib/api/app', () => ({
	api: { GET: mocks.get, POST: mocks.post, PUT: mocks.put, DELETE: mocks.del }
}));

const tag = (key: string, over: Partial<Tag> = {}): Tag => ({
	key,
	name: null,
	description: null,
	color: '#e8590c',
	is_default: true,
	deletable: true,
	mail_count: 0,
	...over
});
const DESCRIPTION = 'Professional exchanges that need no immediate action.';
const important = tag('important', { mail_count: 3 });
const work = tag('work', { color: '#f59f00' });
const spam = tag('spam', { color: '#74b816', deletable: false });
const invoices = tag('invoices', {
	name: 'Invoices',
	description: 'Receipts.',
	color: '#123456',
	is_default: false,
	mail_count: 42
});

let tags: Tag[];
const ok = { data: {}, response: { status: 200 } };
const gone = { response: { status: 204 } };
const refused = (code: string, status: number) => ({
	error: { error: { code, message: 'invented' } },
	response: { status }
});

beforeEach(async () => {
	tags = [important, work, spam, invoices];
	mocks.goto.mockReset().mockResolvedValue(undefined);
	mocks.navigated.mockReset();
	mocks.get
		.mockReset()
		.mockImplementation(() => Promise.resolve({ data: tags, response: { status: 200 } }));
	mocks.post.mockReset().mockResolvedValue(ok);
	mocks.put.mockReset().mockResolvedValue(ok);
	mocks.del.mockReset().mockResolvedValue(gone);
	messages.hide();
	locale.set('en');
	await runThemeScript();
});

async function open(key?: string) {
	mocks.page.url = new URL('http://localhost/settings/tag');
	if (key !== undefined) mocks.page.url.searchParams.set('key', key);
	const screen = await render(Page);
	return screen;
}

type Screen = Awaited<ReturnType<typeof open>>;

const name = (screen: Screen) => screen.getByLabelText('Name', { exact: true });
const description = (screen: Screen) => screen.getByLabelText('Description', { exact: true });
const press = (screen: Screen, label: string) =>
	screen.getByRole('button', { name: label, exact: true }).click();
const back = () =>
	expect(mocks.goto).toHaveBeenCalledExactlyOnceWith('/settings#tags', {
		replace: true
	});

/** The body of the one call made. */
const sent = (call: typeof mocks.put) =>
	(call.mock.calls[0] as [string, { body: unknown }])[1].body;

describe('a new tag', () => {
	it('starts with the first colour no tag uses, and is created trimmed', async () => {
		const screen = await open();
		await expect.element(screen.getByRole('heading', { name: 'New tag' })).toBeInTheDocument();
		await expect.element(screen.getByRole('radio', { name: 'Green' })).toBeChecked();
		expect(screen.getByRole('button', { name: 'Delete…' }).elements()).toHaveLength(0);
		expect(screen.getByRole('link').elements()).toHaveLength(0);
		await name(screen).fill('  Travel ');
		await description(screen).fill(' Tickets and bookings. ');
		await press(screen, 'Create');
		await vi.waitFor(back);
		expect(mocks.post).toHaveBeenCalledOnce();
		expect(mocks.post.mock.calls[0][0]).toBe('/api/v1/tags');
		expect(sent(mocks.post)).toEqual({
			name: 'Travel',
			description: 'Tickets and bookings.',
			color: '#2f9e44'
		});
	});

	it('takes another colour', async () => {
		const screen = await open();
		await screen.getByRole('radio', { name: 'Other' }).click();
		await screen.getByLabelText('Choose the colour').fill('#010203');
		await name(screen).fill('Travel');
		await description(screen).fill('Tickets.');
		await press(screen, 'Create');
		await vi.waitFor(back);
		expect(sent(mocks.post)).toMatchObject({ color: '#010203' });
	});

	it('refuses an empty name and an empty description, each with its message', async () => {
		const screen = await open();
		await name(screen).fill('   ');
		await press(screen, 'Create');
		await expect.element(screen.getByText('Give the tag a name.')).toBeInTheDocument();
		await expect
			.element(screen.getByText('Say which mails Claude files under it.'))
			.toBeInTheDocument();
		await expect.element(name(screen)).toHaveAttribute('aria-invalid', 'true');
		await expect.element(name(screen)).toHaveAccessibleDescription('Give the tag a name.');
		await expect.element(name(screen)).toHaveFocus();
		await name(screen).fill('Travel');
		await press(screen, 'Create');
		expect(screen.getByText('Give the tag a name.').elements()).toHaveLength(0);
		await expect.element(description(screen)).toHaveFocus();
		expect(mocks.post).not.toHaveBeenCalled();
	});

	it('limits the two texts', async () => {
		const screen = await open();
		await expect.element(name(screen)).toHaveAttribute('maxlength', '40');
		await expect.element(description(screen)).toHaveAttribute('maxlength', '500');
	});

	it('refuses a name another tag shows', async () => {
		const screen = await open();
		await name(screen).fill(' important');
		await description(screen).fill('Tickets.');
		await press(screen, 'Create');
		await expect.element(screen.getByText('A tag already has this name.')).toBeInTheDocument();
		expect(mocks.post).not.toHaveBeenCalled();
	});

	it('does not take back a default name another tag has in the other language', async () => {
		tags = [
			tag('work', { name: 'Job' }),
			tag('mine', { name: 'Travail', description: 'Mine.', is_default: false })
		];
		const screen = await open('work');
		await press(screen, 'Original texts');
		await press(screen, 'Save');
		await expect.element(screen.getByText('A tag already has this name.')).toBeInTheDocument();
		expect(mocks.put).not.toHaveBeenCalled();
	});

	it('that already reads as another in French can still change colour', async () => {
		tags = [work, tag('travail', { name: 'Travail', description: 'Mine.', is_default: false })];
		const screen = await open('travail');
		await screen.getByRole('radio', { name: 'Green' }).click();
		await screen.getByRole('button', { name: 'Save' }).click();
		await expect.poll(() => mocks.put.mock.calls.length).toBe(1);
		expect(mocks.put.mock.calls[0][1]).toMatchObject({
			body: { name: 'Travail', description: 'Mine.', color: '#2f9e44' }
		});
	});

	it('keeps what was typed when the server refuses', async () => {
		mocks.post.mockResolvedValueOnce(refused('tag_name_taken', 409));
		const screen = await open();
		await name(screen).fill('Travel');
		await description(screen).fill('Tickets.');
		await press(screen, 'Create');
		await expect.element(screen.getByText('A tag already has this name.')).toBeInTheDocument();
		await expect.element(name(screen)).toHaveAttribute('aria-invalid', 'true');
		await expect.element(name(screen)).toHaveValue('Travel');
		expect(mocks.goto).not.toHaveBeenCalled();
		// Another failure, and no answer at all.
		mocks.post.mockResolvedValueOnce(refused('internal', 500));
		await press(screen, 'Create');
		await expect.element(screen.getByText(/Something went wrong/)).toBeInTheDocument();
		mocks.post.mockRejectedValueOnce(new TypeError('Failed to fetch'));
		await press(screen, 'Create');
		await expect.element(screen.getByText(/Something went wrong/)).toBeInTheDocument();
		await expect.element(description(screen)).toHaveValue('Tickets.');
	});

	it('does nothing at a second press, and does not move who left', async () => {
		let answer: (value: unknown) => void = () => {};
		mocks.post.mockReturnValue(new Promise((resolve) => (answer = resolve)));
		const screen = await open();
		await name(screen).fill('Travel');
		await description(screen).fill('Tickets.');
		await press(screen, 'Create');
		await userEvent.click(name(screen));
		await userEvent.keyboard('{Enter}');
		expect(mocks.post).toHaveBeenCalledOnce();
		await screen.unmount();
		answer(ok);
		await new Promise((resolve) => setTimeout(resolve, 20));
		expect(mocks.goto).not.toHaveBeenCalled();
	});

	it('is left with Cancel', async () => {
		const screen = await open();
		await press(screen, 'Cancel');
		back();
		expect(mocks.post).not.toHaveBeenCalled();
	});
});

describe('a tag', () => {
	it('of the default ones shows its translated texts, and sends them as null', async () => {
		const screen = await open('work');
		await expect.element(name(screen)).toHaveValue('Work');
		await expect.element(description(screen)).toHaveValue(DESCRIPTION);
		await expect.element(screen.getByText(/stays “work”/)).toBeInTheDocument();
		await expect.element(screen.getByRole('radio', { name: 'Amber' })).toBeChecked();
		expect(screen.getByRole('button', { name: 'Original texts' }).elements()).toHaveLength(0);
		await screen.getByRole('radio', { name: 'Red' }).click();
		await press(screen, 'Save');
		await vi.waitFor(back);
		expect(mocks.put.mock.calls[0]).toMatchObject([
			'/api/v1/tags/{key}',
			{ params: { path: { key: 'work' } } }
		]);
		expect(sent(mocks.put)).toEqual({ name: null, description: null, color: '#c92a2a' });
	});

	it('takes back the original texts, which Save keeps', async () => {
		tags = [tag('work', { name: 'Job', description: 'My job.' })];
		const screen = await open('work');
		await expect.element(name(screen)).toHaveValue('Job');
		await press(screen, 'Original texts');
		await expect.element(name(screen)).toHaveValue('Work');
		await expect.element(description(screen)).toHaveValue(DESCRIPTION);
		expect(mocks.put).not.toHaveBeenCalled();
		await press(screen, 'Save');
		await vi.waitFor(back);
		expect(sent(mocks.put)).toMatchObject({ name: null, description: null });
	});

	it('offers the original texts when one of them alone is the user’s', async () => {
		tags = [tag('work', { description: 'My job.' })];
		const screen = await open('work');
		await expect
			.element(screen.getByRole('button', { name: 'Original texts' }))
			.toBeInTheDocument();
	});

	it('of the user shows its own, and its other colour', async () => {
		const screen = await open('invoices');
		await expect.element(screen.getByRole('heading', { name: 'Tag' })).toBeInTheDocument();
		await expect.element(name(screen)).toHaveValue('Invoices');
		await expect.element(screen.getByRole('radio', { name: 'Other' })).toBeChecked();
		await expect.element(screen.getByLabelText('Choose the colour')).toHaveValue('#123456');
		expect(screen.getByRole('button', { name: 'Original texts' }).elements()).toHaveLength(0);
		await expect
			.element(screen.getByRole('link', { name: 'See its 42 mails' }))
			.toHaveAttribute('href', '/inbox?in=everywhere&tag=invoices&spam=shown');
		await description(screen).fill('Receipts, orders.');
		await press(screen, 'Save');
		await vi.waitFor(back);
		expect(sent(mocks.put)).toEqual({
			name: 'Invoices',
			description: 'Receipts, orders.',
			color: '#123456'
		});
	});

	it('that is gone says so on Save, and keeps the page', async () => {
		mocks.put.mockResolvedValue(refused('not_found', 404));
		const screen = await open('invoices');
		await press(screen, 'Save');
		await expect.element(screen.getByText('This tag no longer exists.')).toBeInTheDocument();
		await expect.element(name(screen)).toHaveValue('Invoices');
		expect(mocks.goto).not.toHaveBeenCalled();
	});

	it('that does not exist says so, with a way back', async () => {
		const screen = await open('nothing');
		await expect.element(screen.getByText('This tag no longer exists.')).toBeInTheDocument();
		expect(screen.getByRole('textbox').elements()).toHaveLength(0);
		await press(screen, 'Back to Settings');
		back();
	});

	it('loads again with "Try again"', async () => {
		mocks.get.mockRejectedValueOnce(new TypeError('Failed to fetch'));
		const screen = await open('work');
		await expect.element(screen.getByText('Server unreachable')).toBeInTheDocument();
		await press(screen, 'Try again');
		await expect.element(name(screen)).toHaveValue('Work');
	});

	it('protected says why it is not deleted', async () => {
		const screen = await open('spam');
		await expect.element(screen.getByText(/cannot be deleted/)).toBeInTheDocument();
		expect(screen.getByRole('button', { name: 'Delete…' }).elements()).toHaveLength(0);
	});
});

const dialog = () => page.getByRole('dialog');
const target = () => dialog().getByRole('combobox');
const confirm = () => dialog().getByRole('button', { name: 'Delete', exact: true }).click();
const query = () => (mocks.del.mock.calls[0] as [string, { params: unknown }])[1].params;

async function ask(key: string) {
	const screen = await open(key);
	await press(screen, 'Delete…');
	await expect.element(dialog()).toBeInTheDocument();
	return screen;
}

describe('deleting', () => {
	it('asks where the mails go, never to spam, with Cancel focused', async () => {
		await ask('invoices');
		await expect.element(dialog()).toHaveAccessibleName('Delete \u2068Invoices\u2069?');
		await expect.element(dialog()).toHaveAccessibleDescription('Claude no longer picks it.');
		await expect.element(dialog().getByRole('button', { name: 'Cancel' })).toHaveFocus();
		await expect.element(dialog().getByLabelText('Its 42 mails go to')).toBeInTheDocument();
		const options = [...(target().element() as HTMLSelectElement).options];
		expect(options.map((option) => option.text)).toEqual(['No tag', 'Important', 'Work']);
		await expect.element(dialog().getByText(/old label/)).toBeInTheDocument();
		expect(
			dialog()
				.getByText(/Home cannot tell/)
				.elements()
		).toHaveLength(0);
		await confirm();
		await vi.waitFor(back);
		expect(mocks.del.mock.calls[0][0]).toBe('/api/v1/tags/{key}');
		expect(query()).toEqual({ path: { key: 'invoices' }, query: {} });
		expect(messages.current?.text).toBe('\u2068Invoices\u2069 was deleted.');
	});

	it('sends the mails to the tag chosen', async () => {
		await ask('invoices');
		await target().selectOptions('Work');
		await confirm();
		await vi.waitFor(back);
		expect(query()).toEqual({ path: { key: 'invoices' }, query: { move_to: 'work' } });
	});

	it('has no choice without mails', async () => {
		await ask('work');
		expect(target().elements()).toHaveLength(0);
		expect(
			dialog()
				.getByText(/old label/)
				.elements()
		).toHaveLength(0);
	});

	it('counts the mails as they are when it opens', async () => {
		const screen = await open('work');
		await expect.element(name(screen)).toHaveValue('Work');
		tags = [important, { ...work, mail_count: 1 }, spam];
		await name(screen).fill('Job');
		await press(screen, 'Delete…');
		await expect.element(dialog().getByLabelText('Its mail goes to')).toBeInTheDocument();
		// What is being typed is not touched.
		await expect.element(name(screen)).toHaveValue('Job');
	});

	it('warns for the important tag', async () => {
		await ask('important');
		await expect.element(dialog().getByText(/Home cannot tell/)).toBeInTheDocument();
	});

	it('deletes nothing with Cancel', async () => {
		await ask('invoices');
		await dialog().getByRole('button', { name: 'Cancel' }).click();
		await expect.element(dialog()).not.toBeInTheDocument();
		expect(mocks.del).not.toHaveBeenCalled();
	});

	it('shows a refusal in the dialog, which stays open', async () => {
		mocks.del.mockResolvedValueOnce(refused('tag_in_use', 409));
		await ask('invoices');
		await confirm();
		await expect
			.element(dialog().getByText('This tag is in use and cannot be deleted.'))
			.toBeInTheDocument();
		mocks.del.mockRejectedValueOnce(new TypeError('Failed to fetch'));
		await confirm();
		await expect.element(dialog().getByText(/Something went wrong/)).toBeInTheDocument();
		expect(mocks.goto).not.toHaveBeenCalled();
	});

	it('takes a target deleted meanwhile off the list', async () => {
		mocks.del.mockResolvedValueOnce(refused('invalid_request', 422));
		await ask('invoices');
		await target().selectOptions('Work');
		tags = [important, spam, invoices];
		await confirm();
		await expect
			.element(dialog().getByText('That tag no longer exists. Choose another one.'))
			.toBeInTheDocument();
		await vi.waitFor(() =>
			expect((target().element() as HTMLSelectElement).options).toHaveLength(2)
		);
		mocks.del.mockClear();
		await confirm();
		await vi.waitFor(back);
		expect(query()).toEqual({ path: { key: 'invoices' }, query: {} });
	});

	it('is done when another device did it', async () => {
		mocks.del.mockResolvedValue(refused('not_found', 404));
		await ask('invoices');
		await confirm();
		await vi.waitFor(back);
	});
});

/** As SvelteKit says it once the page is there. */
function cameFrom(pathname: string, type = 'link', delta?: number) {
	mocks.navigated({ from: { url: new URL(pathname, 'http://localhost') }, type, delta });
}

describe('leaving', () => {
	const spy = () => vi.spyOn(history, 'back');
	let goBack: ReturnType<typeof spy>;
	beforeEach(() => {
		goBack = spy().mockImplementation(() => {});
	});
	afterEach(() => goBack.mockRestore());

	it.each([
		['Cancel', () => Promise.resolve()],
		['Save', () => Promise.resolve()]
	])('with %s goes back in the history when Settings opened the page', async (label) => {
		const screen = await open('work');
		await expect.element(name(screen)).toHaveValue('Work');
		cameFrom('/settings');
		await press(screen, label);
		await vi.waitFor(() => expect(goBack).toHaveBeenCalledOnce());
		expect(mocks.goto).not.toHaveBeenCalled();
	});

	it('goes back once, however often Cancel is pressed', async () => {
		const screen = await open('work');
		await expect.element(name(screen)).toHaveValue('Work');
		cameFrom('/settings');
		await press(screen, 'Cancel');
		await press(screen, 'Cancel');
		expect(goBack).toHaveBeenCalledOnce();
	});

	it('goes back after a deletion too, and after Forward', async () => {
		await ask('invoices');
		cameFrom('/settings', 'popstate', 1);
		await confirm();
		await vi.waitFor(() => expect(goBack).toHaveBeenCalledOnce());
		expect(mocks.goto).not.toHaveBeenCalled();
	});

	it.each([
		['another page', '/inbox', 'link', undefined],
		['Settings by Back', '/settings', 'popstate', -1]
	])('replaces the entry when reached from %s', async (_, from, type, delta) => {
		const screen = await open('work');
		await expect.element(name(screen)).toHaveValue('Work');
		cameFrom(from, type, delta);
		await press(screen, 'Cancel');
		back();
		expect(goBack).not.toHaveBeenCalled();
	});
});

describe('a save', () => {
	it('of a new tag says so', async () => {
		const screen = await open();
		await name(screen).fill('Travel');
		await description(screen).fill('Tickets.');
		await press(screen, 'Create');
		await vi.waitFor(back);
		expect(messages.current?.text).toBe('Tag created. Claude can pick it for the next mails.');
	});

	it('of a tag says so', async () => {
		const screen = await open('work');
		await press(screen, 'Save');
		await vi.waitFor(back);
		expect(messages.current?.text).toBe('Tag saved.');
	});

	it('pending takes nothing more', async () => {
		mocks.put.mockReturnValue(new Promise(() => {}));
		const screen = await open('work');
		await press(screen, 'Save');
		await expect.element(screen.getByRole('button', { name: 'Save' })).toBeDisabled();
		// Past the disabled button, as a script or a fast Enter would.
		document.querySelector('form')!.requestSubmit();
		await new Promise((resolve) => setTimeout(resolve, 20));
		expect(mocks.put).toHaveBeenCalledOnce();
	});

	it('refused takes each error away as its field is typed in', async () => {
		const screen = await open();
		await press(screen, 'Create');
		await expect.element(screen.getByRole('alert')).toBeInTheDocument();
		expect(screen.getByRole('alert').elements()).toHaveLength(1);
		await expect
			.element(description(screen))
			.toHaveAccessibleDescription('Say which mails Claude files under it.');
		await name(screen).fill('T');
		expect(screen.getByText('Give the tag a name.').elements()).toHaveLength(0);
		await expect.element(name(screen)).not.toHaveAttribute('aria-invalid');
		await description(screen).fill('T');
		expect(screen.getByText('Say which mails Claude files under it.').elements()).toHaveLength(0);
		await expect.element(description(screen)).not.toHaveAttribute('aria-invalid');
	});

	it('accepts another case of its own name, and refuses the name of another', async () => {
		const screen = await open('invoices');
		await name(screen).fill('Work');
		await press(screen, 'Save');
		await expect.element(screen.getByText('A tag already has this name.')).toBeInTheDocument();
		expect(mocks.put).not.toHaveBeenCalled();
		await name(screen).fill('INVOICES');
		await press(screen, 'Save');
		await vi.waitFor(back);
		expect(sent(mocks.put)).toMatchObject({ name: 'INVOICES' });
	});
});

describe('the page of a tag', () => {
	it('tries again after an answered error', async () => {
		mocks.get.mockResolvedValueOnce(refused('internal', 500));
		const screen = await open('work');
		await press(screen, 'Try again');
		await expect.element(name(screen)).toHaveValue('Work');
	});

	it('has no link without mails', async () => {
		const screen = await open('work');
		await expect.element(name(screen)).toHaveValue('Work');
		expect(screen.getByRole('link').elements()).toHaveLength(0);
	});

	it('says "its mail" for one', async () => {
		tags = [tag('work', { mail_count: 1 })];
		const screen = await open('work');
		await expect.element(screen.getByRole('link', { name: 'See its mail' })).toBeInTheDocument();
	});

	it.each([{ name: 'Job' }, { description: 'My job.' }])(
		'offers the original texts for %o alone',
		async (over) => {
			tags = [tag('work', over)];
			const screen = await open('work');
			await expect
				.element(screen.getByRole('button', { name: 'Original texts' }))
				.toBeInTheDocument();
		}
	);
});

/** The next answer, given by hand. */
function held(call: typeof mocks.get) {
	let answer: (value: unknown) => void = () => {};
	call.mockReturnValueOnce(new Promise((resolve) => (answer = resolve)));
	return (value: unknown) => answer(value);
}

const deleteButton = () => dialog().getByRole('button', { name: 'Delete', exact: true });

describe('the delete dialog', () => {
	it('waits for the counts before it deletes', async () => {
		const screen = await open('invoices');
		await expect.element(name(screen)).toHaveValue('Invoices');
		const answer = held(mocks.get);
		await press(screen, 'Delete…');
		await expect.element(deleteButton()).toBeDisabled();
		answer({ data: tags, response: { status: 200 } });
		await expect.element(deleteButton()).toBeEnabled();
	});

	it('keeps the counts and the targets when they cannot be read again', async () => {
		const screen = await open('invoices');
		await expect.element(name(screen)).toHaveValue('Invoices');
		mocks.get.mockRejectedValueOnce(new TypeError('Failed to fetch'));
		await press(screen, 'Delete…');
		await expect.element(deleteButton()).toBeEnabled();
		await expect.element(dialog().getByLabelText('Its 42 mails go to')).toBeInTheDocument();
		expect((target().element() as HTMLSelectElement).options).toHaveLength(3);
	});

	it('deletes once, and does not move who left', async () => {
		const answer = held(mocks.del);
		const screen = await open('invoices');
		await press(screen, 'Delete…');
		await confirm();
		await expect.element(deleteButton()).toBeDisabled();
		(deleteButton().element() as HTMLButtonElement).click();
		expect(mocks.del).toHaveBeenCalledOnce();
		await screen.unmount();
		answer(gone);
		await new Promise((resolve) => setTimeout(resolve, 20));
		expect(mocks.goto).not.toHaveBeenCalled();
		expect(messages.current).toBeNull();
	});

	it('shows a late refusal under the form, and starts anew when reopened', async () => {
		const answer = held(mocks.del);
		const screen = await ask('invoices');
		await target().selectOptions('Work');
		await confirm();
		await dialog().getByRole('button', { name: 'Cancel' }).click();
		await expect.element(dialog()).not.toBeInTheDocument();
		answer(refused('tag_in_use', 409));
		await expect
			.element(screen.getByText('This tag is in use and cannot be deleted.'))
			.toBeInTheDocument();
		await press(screen, 'Delete…');
		await expect.element(target()).toHaveValue('');
		expect(dialog().getByText('This tag is in use and cannot be deleted.').elements()).toHaveLength(
			0
		);
	});

	it('says a plain error for a 422 without a target', async () => {
		mocks.del.mockResolvedValue(refused('invalid_request', 422));
		await ask('invoices');
		await confirm();
		await expect.element(dialog().getByRole('alert')).toBeInTheDocument();
		expect(
			dialog()
				.getByText(/That tag no longer exists/)
				.elements()
		).toHaveLength(0);
		expect(mocks.goto).not.toHaveBeenCalled();
	});

	it('keeps the name of a tag deleted elsewhere', async () => {
		mocks.del.mockResolvedValue(refused('not_found', 404));
		const screen = await open('invoices');
		await expect.element(name(screen)).toHaveValue('Invoices');
		tags = [important, work, spam];
		await press(screen, 'Delete…');
		await expect.element(dialog()).toHaveAccessibleName('Delete \u2068Invoices\u2069?');
		await confirm();
		await vi.waitFor(back);
		expect(messages.current?.text).toBe('\u2068Invoices\u2069 was deleted.');
	});
});

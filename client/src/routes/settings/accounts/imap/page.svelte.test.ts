import { beforeEach, describe, expect, it, vi } from 'vitest';
import { render } from 'vitest-browser-svelte';
import { locale } from '../../../../lib/i18n/locale.svelte';
import { runThemeScript } from '../../../../lib/theme/script';
import { messages } from '../../../../lib/ui';
import '../../../../lib/ui/tokens.css';
import Page from './+page.svelte';

const mocks = vi.hoisted(() => ({
	goto: vi.fn(),
	get: vi.fn(),
	post: vi.fn(),
	page: { url: new URL('http://localhost/') }
}));
vi.mock('$app/navigation', () => ({ goto: mocks.goto }));
vi.mock('$app/state', () => ({ page: mocks.page }));
vi.mock('../../../../lib/api/app', () => ({ api: { GET: mocks.get, POST: mocks.post } }));

const FINGERPRINT = '0123456789abcdef'.repeat(4);
const OTHER_FINGERPRINT = 'fedcba9876543210'.repeat(4);
const connected = { data: { status: 'connected', account_id: 1 } };
const unknown = (fingerprint = FINGERPRINT) => ({
	data: { status: 'certificate_unknown', fingerprint }
});
const refused = (code: string) => ({ error: { error: { code, message: 'invented' } } });

beforeEach(async () => {
	mocks.goto.mockReset().mockResolvedValue(undefined);
	mocks.get.mockReset();
	mocks.post.mockReset();
	messages.hide();
	locale.set('en');
	await runThemeScript();
});

function open(query: string) {
	mocks.page.url = new URL(`/settings/accounts/imap?${query}`, 'http://localhost');
	return render(Page);
}

type Screen = Awaited<ReturnType<typeof open>>;

const field = (screen: Screen, label: string) => screen.getByLabelText(label, { exact: true });

async function fill(screen: Screen, values: Record<string, string>) {
	for (const [label, value] of Object.entries(values)) await field(screen, label).fill(value);
}

const submit = (screen: Screen, name = 'Connect') =>
	screen.getByRole('button', { name, exact: true }).click();

/** The body of the request number `index`. */
const sent = (index: number) =>
	(mocks.post.mock.calls[index] as [string, { body: Record<string, unknown> }])[1].body;

/** Fills and sends the Proton Mail form. */
async function proton() {
	const screen = await open('kind=proton');
	await fill(screen, {
		'Email address': 'ann@example.com',
		'User name': ' ann-bridge ',
		Password: ' invented password '
	});
	await submit(screen);
	return screen;
}

describe('connecting', () => {
	it('starts with the settings of Bridge, and sends them', async () => {
		mocks.post.mockResolvedValue(connected);
		await proton();
		await vi.waitFor(() => expect(mocks.goto).toHaveBeenCalledExactlyOnceWith('/settings'));
		expect(mocks.post).toHaveBeenCalledOnce();
		expect(mocks.post.mock.calls[0]).toMatchObject([
			'/api/v1/accounts/imap',
			{
				body: {
					email: 'ann@example.com',
					host: '127.0.0.1',
					port: 1143,
					tls: 'starttls',
					username: 'ann-bridge',
					// A password may start or end with a space.
					password: ' invented password ',
					certificate: null,
					authserv_id: null
				}
			}
		]);
		expect(messages.current?.text).toBe('ann@example.com is connected.');
	});

	it('connects another mailbox, with its authentication server', async () => {
		mocks.post.mockResolvedValue(connected);
		const screen = await open('kind=other');
		await expect.element(field(screen, 'Server')).toHaveValue('');
		await expect.element(field(screen, 'Port')).toHaveValue('993');
		await expect.element(screen.getByRole('radio', { name: 'TLS', exact: true })).toBeChecked();
		await expect.element(screen.getByText(/application password/)).toBeVisible();
		await fill(screen, {
			'Email address': 'bob@example.org',
			Server: ' imap.example.org ',
			Port: '143',
			'User name': 'bob',
			Password: 'invented'
		});
		await screen.getByRole('radio', { name: 'STARTTLS' }).click();
		await screen.getByText('Advanced').click();
		await field(screen, 'Authentication server name').fill(' mx.example.org ');
		await submit(screen);
		await vi.waitFor(() => expect(mocks.post).toHaveBeenCalledOnce());
		expect(sent(0)).toMatchObject({
			host: 'imap.example.org',
			port: 143,
			tls: 'starttls',
			authserv_id: 'mx.example.org'
		});
	});

	it('refuses a wrong port without asking the server', async () => {
		const screen = await open('kind=proton');
		await fill(screen, {
			'Email address': 'ann@example.com',
			Port: '70000',
			'User name': 'ann',
			Password: 'invented'
		});
		await submit(screen);
		await expect.element(screen.getByRole('alert')).toMatchTextContent('from 1 to 65535');
		expect(mocks.post).not.toHaveBeenCalled();
	});

	it.each([
		['login_refused', /refused the user name or the password/],
		['invalid_request', /A field is not valid/],
		['account_exists', /already connected/]
	])('explains %s and keeps what was typed', async (code, text) => {
		mocks.post.mockResolvedValue(refused(code));
		const screen = await proton();
		await expect.element(screen.getByRole('alert')).toMatchTextContent(text);
		await expect.element(field(screen, 'Password')).toHaveValue(' invented password ');
		await expect.element(screen.getByRole('button', { name: 'Connect' })).toBeEnabled();
		expect(mocks.goto).not.toHaveBeenCalled();
	});

	it('says when the server cannot be reached', async () => {
		mocks.post.mockRejectedValue(new TypeError('Failed to fetch'));
		const screen = await proton();
		await expect.element(screen.getByRole('alert')).toMatchTextContent('Something went wrong');
	});

	it('sends the form once while the request runs', async () => {
		mocks.post.mockReturnValue(new Promise(() => {}));
		const screen = await proton();
		await expect.element(screen.getByRole('button', { name: 'Connect' })).toBeDisabled();
	});

	it('does not move someone who left before the answer', async () => {
		let answer: (value: unknown) => void = () => {};
		mocks.post.mockReturnValue(new Promise((resolve) => (answer = resolve)));
		const screen = await proton();
		await vi.waitFor(() => expect(mocks.post).toHaveBeenCalledOnce());
		await screen.unmount();
		const [, { signal }] = mocks.post.mock.calls[0] as [string, { signal: AbortSignal }];
		expect(signal.aborted).toBe(true);
		answer(connected);
		await new Promise((resolve) => setTimeout(resolve));
		expect(mocks.goto).not.toHaveBeenCalled();
		expect(messages.current).toBeNull();
	});

	it('goes back without connecting', async () => {
		const screen = await open('kind=other');
		await screen.getByRole('button', { name: 'Cancel' }).click();
		expect(mocks.goto).toHaveBeenCalledExactlyOnceWith('/settings');
		expect(mocks.post).not.toHaveBeenCalled();
	});
});

describe('an unknown certificate', () => {
	const dialog = (screen: Screen) =>
		screen.getByRole('dialog', { name: 'Is this the right server?' });
	const trust = (screen: Screen) =>
		dialog(screen).getByRole('button', { name: 'Trust and connect' }).click();

	it('shows the fingerprint and how to compare it, with the focus on Cancel', async () => {
		mocks.post.mockResolvedValue(unknown());
		const screen = await proton();
		await expect.element(dialog(screen)).toMatchTextContent(FINGERPRINT);
		await expect.element(dialog(screen)).toMatchTextContent('Your password was not sent.');
		await expect.element(dialog(screen)).toMatchTextContent('Bridge signs its own certificate');
		await expect.element(dialog(screen)).toMatchTextContent('on the machine of the server');
		await expect.element(dialog(screen)).toMatchTextContent('-connect 127.0.0.1:1143');
		const cancel = dialog(screen).getByRole('button', { name: 'Cancel' });
		await expect.element(cancel).toHaveFocus();
		await cancel.click();
		await expect.element(dialog(screen)).not.toBeInTheDocument();
		expect(mocks.post).toHaveBeenCalledOnce();
		await expect.element(field(screen, 'User name')).toHaveValue(' ann-bridge ');
		// Seen, not accepted: it is never sent.
		await submit(screen);
		await vi.waitFor(() => expect(mocks.post).toHaveBeenCalledTimes(2));
		expect(sent(1)).toMatchObject({ certificate: null });
	});

	// The same command on the server's side would show an interceptor's certificate too.
	it('sends to the provider for the fingerprint of another mailbox', async () => {
		mocks.post.mockResolvedValue(unknown());
		const screen = await open('kind=other');
		await fill(screen, {
			'Email address': 'bob@example.org',
			Server: 'imap.example.org',
			'User name': 'bob',
			Password: 'invented'
		});
		await submit(screen);
		await expect.element(dialog(screen)).toMatchTextContent('someone may be intercepting');
		await expect.element(dialog(screen)).toMatchTextContent('your provider or the administrator');
	});

	it('sends the form again with the accepted certificate', async () => {
		mocks.post.mockResolvedValueOnce(unknown()).mockResolvedValueOnce(connected);
		const screen = await proton();
		await trust(screen);
		await vi.waitFor(() => expect(mocks.goto).toHaveBeenCalledExactlyOnceWith('/settings'));
		expect(sent(1)).toEqual({ ...sent(0), certificate: FINGERPRINT });
	});

	it('does not ask twice when the password was wrong', async () => {
		mocks.post
			.mockResolvedValueOnce(unknown())
			.mockResolvedValueOnce(refused('login_refused'))
			.mockResolvedValueOnce(connected);
		const screen = await proton();
		await trust(screen);
		await expect.element(screen.getByRole('alert')).toMatchTextContent(/refused/);
		await submit(screen);
		await vi.waitFor(() => expect(mocks.goto).toHaveBeenCalledOnce());
		expect(sent(2)).toMatchObject({ certificate: FINGERPRINT });
	});

	it.each([
		['Port', '1144', { port: 1144 }],
		['Server', '192.0.2.7', { host: '192.0.2.7' }]
	])('accepts it for that server only (%s)', async (label, value, changed) => {
		mocks.post.mockResolvedValueOnce(unknown()).mockResolvedValue(refused('login_refused'));
		const screen = await proton();
		await trust(screen);
		await expect.element(screen.getByRole('alert')).toBeVisible();
		await field(screen, label).fill(value);
		await submit(screen);
		await vi.waitFor(() => expect(mocks.post).toHaveBeenCalledTimes(3));
		expect(sent(2)).toMatchObject({ ...changed, certificate: null });
	});

	it('asks again, and says so, when the certificate changed', async () => {
		mocks.post.mockResolvedValueOnce(unknown()).mockResolvedValueOnce(unknown(OTHER_FINGERPRINT));
		const screen = await proton();
		await expect.element(dialog(screen)).not.toMatchTextContent('changed since');
		await trust(screen);
		await expect.element(dialog(screen)).toMatchTextContent(OTHER_FINGERPRINT);
		await expect.element(dialog(screen)).toMatchTextContent('changed since the last attempt');
	});
});

describe('reconnecting', () => {
	const accounts = (last_error: string | null = null, provider = 'imap') => ({
		data: { accounts: [{ id: 3, provider, email: 'ann@example.com', last_error }], connectable: [] }
	});

	it('asks for everything but the address', async () => {
		mocks.get.mockResolvedValue(accounts());
		mocks.post.mockResolvedValue({ data: { status: 'reconnected', account_id: 3 } });
		const screen = await open('account=3');
		await expect.element(screen.getByText('ann@example.com')).toBeVisible();
		await expect.element(field(screen, 'Email address')).not.toBeInTheDocument();
		await expect.element(screen.getByRole('radio', { name: 'Another' })).toBeChecked();
		await expect.element(screen.getByText(/write it again if you had one/)).toBeVisible();
		// Choosing Proton Mail fills in Bridge's address.
		await screen.getByRole('radio', { name: 'Proton Mail' }).click();
		await expect.element(field(screen, 'Server')).toHaveValue('127.0.0.1');
		await fill(screen, { 'User name': 'ann', Password: 'invented' });
		await submit(screen, 'Reconnect');
		await vi.waitFor(() => expect(mocks.goto).toHaveBeenCalledExactlyOnceWith('/settings'));
		const [path, options] = mocks.post.mock.calls[0] as [string, { params: unknown }];
		expect(path).toBe('/api/v1/accounts/{id}/reconnect/imap');
		expect(options.params).toEqual({ path: { id: 3 } });
		expect(sent(0)).not.toHaveProperty('email');
		expect(sent(0)).toMatchObject({ port: 1143, tls: 'starttls' });
		expect(messages.current?.text).toBe('ann@example.com is reconnected.');
	});

	it('asks and sends no authentication server for Proton Mail', async () => {
		mocks.get.mockResolvedValue(accounts());
		mocks.post.mockResolvedValue(refused('login_refused'));
		const screen = await open('account=3');
		await field(screen, 'Authentication server name').fill('mx.example.org');
		await screen.getByRole('radio', { name: 'Proton Mail' }).click();
		await expect.element(screen.getByText('Advanced')).not.toBeInTheDocument();
		await expect.element(screen.getByText(/its own user name and password/)).toBeVisible();
		await fill(screen, { 'User name': 'ann', Password: 'invented' });
		await submit(screen, 'Reconnect');
		await vi.waitFor(() => expect(mocks.post).toHaveBeenCalledOnce());
		expect(sent(0)).toMatchObject({ authserv_id: null });
	});

	it('starts with Proton Mail when Bridge refused the login', async () => {
		mocks.get.mockResolvedValue(accounts('imap_bridge_login_refused'));
		const screen = await open('account=3');
		await expect.element(screen.getByRole('radio', { name: 'Proton Mail' })).toBeChecked();
		await expect.element(field(screen, 'Port')).toHaveValue('1143');
	});

	it.each([
		['removed', 'account=9', accounts()],
		['of another provider', 'account=3', accounts(null, 'gmail')]
	])('shows no form for an account %s', async (_, query, answer) => {
		mocks.get.mockResolvedValue(answer);
		const screen = await open(query);
		await expect.element(screen.getByRole('alert')).toMatchTextContent('does not exist any more');
		await expect.element(screen.getByLabelText('Password')).not.toBeInTheDocument();
	});

	it('says when the account cannot be loaded', async () => {
		mocks.get.mockRejectedValue(new TypeError('Failed to fetch'));
		const screen = await open('account=3');
		await expect.element(screen.getByRole('alert')).toMatchTextContent('Server unreachable');
	});
});

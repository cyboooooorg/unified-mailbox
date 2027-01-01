import { beforeEach, expect, it, vi } from 'vitest';
import { page as browser } from 'vitest/browser';
import { render } from 'vitest-browser-svelte';
import { locale } from '../i18n/locale.svelte';
import { messages } from '../ui';
import '../ui/tokens.css';
import type { Movable } from './moves';
import TrustSender from './TrustSender.svelte';
import type { TrustPreview } from './trust';

const mocks = vi.hoisted(() => ({ get: vi.fn() }));
const onaccept = vi.fn();
vi.mock('../api/app', () => ({ api: { GET: mocks.get } }));

const PREVIEW: TrustPreview = {
	pattern: 'shop.example',
	kind: 'domain',
	trusted: false,
	rescues_mail: true,
	others: 1
};
const mail = (id: number) => ({
	id,
	location: 'junk' as const,
	folder_path: null,
	sent: false,
	gone: false
});
const dialog = () => browser.getByRole('dialog', { name: 'Always accept @shop.example?' });
const said = () => messages.current?.text;

const gives = (preview: TrustPreview) =>
	mocks.get.mockResolvedValue({ data: preview, response: { status: 200 } });

beforeEach(() => {
	gives(PREVIEW);
	onaccept.mockReset();
	while (messages.current) messages.hide();
	locale.set('en');
});

async function ask() {
	const screen = await render(TrustSender, { id: 5, onaccept });
	const ask = (id: number) =>
		(screen.component as { ask(mail: Movable): Promise<void> }).ask(mail(id));
	await ask(5);
	return { screen, ask };
}
const accept = () => dialog().getByRole('button', { name: 'Always accept' }).click();

it('asks with the sender and the mails, and does nothing when cancelled', async () => {
	await ask();
	await expect
		.element(dialog().getByText(/This mail and 1 other will go from the junk to the inbox\.$/))
		.toBeVisible();
	await dialog().getByRole('button', { name: 'Cancel' }).click();
	await expect.element(dialog()).not.toBeInTheDocument();
	expect(onaccept).not.toHaveBeenCalled();
});

it('closes and hands over what was accepted', async () => {
	await ask();
	await accept();
	expect(onaccept).toHaveBeenCalledExactlyOnceWith(mail(5), PREVIEW);
	await expect.element(dialog()).not.toBeInTheDocument();
});

it('offers only the mails when the sender is accepted already', async () => {
	const trusted = { ...PREVIEW, trusted: true };
	gives(trusted);
	await ask();
	await dialog().getByRole('button', { name: 'Move to inbox' }).click();
	expect(onaccept).toHaveBeenCalledExactlyOnceWith(mail(5), trusted);
});

it('asks nothing when there is nothing to do', async () => {
	gives({ ...PREVIEW, trusted: true, rescues_mail: false, others: 0 });
	await ask();
	expect(said()).toBe('@shop.example is already accepted, and no mail is to come back.');
	await expect.element(dialog()).not.toBeInTheDocument();
});

it.each([
	[409, 'sender_not_verified', 'The sender of this mail is not verified.'],
	[500, 'internal', 'The sender could not be accepted. Try again.']
])('says why it cannot ask (%i)', async (status, code, text) => {
	mocks.get.mockResolvedValue({ error: { error: { code } }, response: { status } });
	await ask();
	expect(said()).toBe(text);
});

it('asks again after a request that did not pass', async () => {
	mocks.get.mockRejectedValueOnce(new TypeError('offline'));
	const { ask: again } = await ask();
	expect(said()).toBe('The sender could not be accepted. Try again.');
	await again(5);
	await expect.element(dialog()).toBeVisible();
});

it('asks about the mail that is open, whatever the answer still on its way', async () => {
	let give: (answer: unknown) => void = () => {};
	const { screen, ask: again } = await ask();
	await screen.rerender({ id: 6, onaccept });
	mocks.get.mockReturnValueOnce(new Promise((resolve) => (give = resolve)));
	const slow = again(6);
	await screen.rerender({ id: 7, onaccept });
	await again(7);
	await expect.element(dialog()).toBeVisible();
	give({ data: { ...PREVIEW, pattern: 'late.example' }, response: { status: 200 } });
	await slow;
	await expect.element(dialog()).toBeVisible();
});

it('drops the question when another mail is open', async () => {
	const { screen, ask: again } = await ask();
	await expect.element(dialog()).toBeVisible();
	await screen.rerender({ id: 6, onaccept });
	await expect.element(dialog()).not.toBeInTheDocument();

	// Or when it opens before the answer.
	let give: (answer: unknown) => void = () => {};
	mocks.get.mockReturnValue(new Promise((resolve) => (give = resolve)));
	const asked = again(6);
	await screen.rerender({ id: 5, onaccept });
	give({ data: PREVIEW, response: { status: 200 } });
	await asked;
	await expect.element(dialog()).not.toBeInTheDocument();
});

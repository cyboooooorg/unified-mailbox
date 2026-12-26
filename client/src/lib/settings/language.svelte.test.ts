import { beforeEach, expect, it, vi } from 'vitest';
import { userEvent } from 'vitest/browser';
import { render } from 'vitest-browser-svelte';
import { locale } from '../i18n/locale.svelte';
import LanguageSection from './LanguageSection.svelte';

const mocks = vi.hoisted(() => ({ choose: vi.fn() }));
vi.mock('../i18n/app', () => ({ languageSync: { choose: mocks.choose } }));

beforeEach(() => {
	mocks.choose.mockReset();
	locale.set('en');
});

it('changes the language once the server has it', async () => {
	mocks.choose.mockImplementation((language: 'en' | 'fr') => {
		locale.set(language);
		return Promise.resolve(true);
	});
	const screen = await render(LanguageSection);
	await userEvent.selectOptions(screen.getByLabelText('Language of the interface'), 'Français');
	await expect.element(screen.getByLabelText("Langue de l'interface")).toHaveValue('fr');
	expect(mocks.choose.mock.calls).toEqual([['fr']]);
	await expect.element(screen.getByRole('alert')).not.toBeInTheDocument();
});

it('says that the server refused, and shows the language kept', async () => {
	mocks.choose.mockResolvedValue(false);
	const screen = await render(LanguageSection);
	const select = screen.getByLabelText('Language of the interface');
	await userEvent.selectOptions(select, 'Français');
	await expect
		.element(screen.getByRole('alert'))
		.toHaveTextContent('Something went wrong. Try again.');
	await expect.element(select).toHaveValue('en');
});

it('forgets the error once a choice is accepted', async () => {
	mocks.choose.mockResolvedValueOnce(false).mockResolvedValueOnce(true);
	const screen = await render(LanguageSection);
	const select = screen.getByLabelText('Language of the interface');
	await userEvent.selectOptions(select, 'Français');
	await expect.element(screen.getByRole('alert')).toBeVisible();
	await userEvent.selectOptions(select, 'Français');
	await expect.element(screen.getByRole('alert')).not.toBeInTheDocument();
});

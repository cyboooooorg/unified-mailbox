import { describe, expect, it } from 'vitest';
import { jobKindLabel } from './job-kind';

describe('jobKindLabel', () => {
	it('known_kind_is_translated', () => {
		expect(jobKindLabel('relabel', { relabel: () => 'Relabelling' })).toBe('Relabelling');
	});

	it('labels_the_removal_of_an_account', () => {
		expect(jobKindLabel('account_removal')).toBe('Account removal');
	});

	it('labels_the_marking_of_mails_read_or_unread', () => {
		expect(jobKindLabel('mails_read')).toBe('Marking mails read or unread');
	});

	it('labels_a_move_and_its_undo', () => {
		expect(jobKindLabel('mails_move')).toBe('Moving mails');
		expect(jobKindLabel('mails_move_undo')).toBe('Putting mails back');
	});

	it('labels_a_lock_job', () => {
		expect(jobKindLabel('mails_lock')).toBe('Updating locks');
	});

	it('labels_a_full_resync', () => {
		expect(jobKindLabel('resync')).toBe('Full resync');
	});

	it('labels_a_history_import', () => {
		expect(jobKindLabel('history_index')).toBe('History import');
	});

	it('unknown_kind_is_shown_raw', () => {
		expect(jobKindLabel('labels_sync')).toBe('labels_sync');
	});

	it.each(['constructor', 'toString'])('inherited_property_%s_is_shown_raw', (kind) => {
		expect(jobKindLabel(kind)).toBe(kind);
		expect(jobKindLabel(kind, { other: () => 'x' })).toBe(kind);
	});
});

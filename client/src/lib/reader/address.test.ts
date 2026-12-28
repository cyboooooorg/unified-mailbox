import { describe, expect, it } from 'vitest';
import { openMail, withMail } from './address';

describe('openMail', () => {
	it.each([
		['mail=12', 12],
		['is=unread&mail=1', 1],
		['', null],
		['mail=', null],
		['mail=0', null],
		['mail=-4', null],
		['mail=4.5', null],
		['mail=1e3', null],
		['mail=%2012', null],
		['mail=abc', null],
		['mail=99999999999999999999', null]
	])('reads %o as %o', (search, id) => {
		expect(openMail(new URLSearchParams(search))).toBe(id);
	});
});

describe('withMail', () => {
	it.each([
		['', 3, '?mail=3'],
		['?is=unread', 3, '?is=unread&mail=3'],
		['?mail=2&is=unread', 3, '?mail=3&is=unread'],
		['?mail=2&is=unread', null, '?is=unread'],
		['?mail=2', null, ''],
		['', null, '']
	])('gives %o with %o as %o', (search, id, expected) => {
		expect(withMail(search, id)).toBe(expected);
	});
});

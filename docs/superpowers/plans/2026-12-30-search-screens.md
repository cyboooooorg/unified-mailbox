# Search, screens: Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use
> superpowers:subagent-driven-development (recommended) or
> superpowers:executing-plans to implement this plan task-by-task. Steps use
> checkbox (`- [ ]`) syntax for tracking.

**Goal:** a search field in the inbox, whose operators become chips.

**Architecture:** `filters.ts` holds two more filters, `text` and `from`. A
pure module, `search.ts`, turns a typed line into the next filters or an error.
A `SearchField` of `lib/ui` knows nothing of mails; `MailList` ties them.

**Tech Stack:** Svelte 5, TypeScript, Paraglide, Vitest, Playwright.

**Spec:** [Search with operators](../specs/2026-12-30-search-design.md),
sections "What is typed" and "Screens".

## Global Constraints

- Operators in French and English, always; every string in both languages.
- 200 characters and 10 values, a letter or a digit: as the server.
- The components of `lib/ui`; borders in `--mute`; 44 px to the touch.
- Test data is invented.

## Review Focus

- A phone's curly quotes, and the no-break spaces inside `« »`.
- A line sent before the tags, accounts or folders are loaded.
- An address opened with values the server refuses: ignored, no 422.
- `/` typed in a field, a dialog or the frame of an open mail.
- A second search after the user chose Inbox again.

### Task 1: the filters

**Files:** `client/src/lib/inbox/filters.ts`, `names.ts`, and their tests.

**Produces:** `Filters.text: string[]`, `Filters.from: string[]`; chips
`{ kind: 'text'; text: string }` and `{ kind: 'from'; text: string }`;
`isSearchable(text: string): boolean`; `SEARCH_MAX = 10`; URL keys `q` and `by`.

### Task 2: the typed line

**Files:** create `client/src/lib/inbox/search.ts` and `search.test.ts`.

**Produces:** `applySearch(line: string, filters: Filters, known: Known,
now: Date): Filters | SearchError`, `Known { tags, accounts, folders }`, each
`null` until loaded; `searchErrorText(error: SearchError): string`.

Tests: every table of the spec, Mailbot's cases, every error.

### Task 3: the field

**Files:** create `client/src/lib/ui/SearchField.svelte`, its test, and
`client/src/lib/inbox/SearchHelp.svelte`; modify `ui/index.ts`, the gallery,
`MailList.svelte`, `Shortcuts.svelte`, `client/messages/*.json`,
`client/README.md`.

Tests: Enter, error, Escape, `/` and its exceptions, help, selecting.

### Task 4: end to end

**Files:** `client/e2e/mails.ts` (learns `text` and `from`),
`client/e2e/inbox.test.ts`.

Then captures for the user, before the pull request.

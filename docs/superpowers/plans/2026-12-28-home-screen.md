# Home Screen Implementation Plan

> **For agentic workers:** steps use checkbox (`- [ ]`) syntax for tracking.
> Tests first. No review after each task: the end-of-branch agents review the
> whole branch (`CLAUDE.md`).

**Goal:** `/` shows what needs attention, and every number opens the inbox on
the mails it counted.

**Architecture:** `lib/home/numbers.ts` holds the filters of each number;
`toQuery` and `toSearch` derive the request and the link. `load.ts` reads
everything at once, `sentence.ts` decides what may be said, `Home.svelte` only
draws. The unread count of the title is one store, started by the layout.

**Tech Stack:** Svelte 5, TypeScript, Vitest (browser mode), Playwright.

**Spec:** `docs/superpowers/specs/2026-12-28-home-design.md`, section "Client".

## Global Constraints

- Types come from `api/openapi.json`; no hand-written copy.
- Components of `lib/ui` and its tokens; no literal colour; no inline script or
  `style` attribute the CSP refuses.
- English and French messages have the same keys.
- 44 px to the touch below 600 px. Test data is invented.

## Review Focus

- A reload that fails while the screen says "nothing": it must stop saying so.
- Midnight passes with the app open: "since yesterday" moves on.
- A tag deleted while its mails still count.
- A number and its link made at different times.
- A sender or a summary that is long, empty or written from right to left.

---

### Task 1: filters of the address

**Files:** `lib/inbox/{filters,names}.ts`, `FiltersPanel.svelte`, messages.

- [ ] `STATES` gains `phishing`, `tagged`, `sort_failed`; `RELATIVE_DAYS` gains
      `2d`; asking for phishing shows spam. Chips, panel, README table.

### Task 2: numbers, sentence, loading

**Produces:** `homeFilters(tags: string[]): HomeFilters`;
`loadHome(api, now): Promise<HomeData | null>`; `sentenceOf(data, stale):
Sentence`; `warningsOf(data): Warning[]`.

- [ ] Each filter as in the table of the spec; no tag `important`; no tag to
      read. Each case of the sentence, by priority. Each warning, in order.

### Task 3: the screen

**Files:** `lib/home/Home.svelte`, `routes/+page.svelte`, `+layout.svelte`;
`routes/+page.ts` goes.

- [ ] Component tests: what shows, what is left out at 0, the links.
- [ ] Refresh on events, reconnection, return to the page and midnight.

### Task 4: the title of the tab

**Produces:** `unread` (`lib/nav/unread.svelte.ts`), `PageTitle.svelte`.

### Task 5: end to end

**Files:** `e2e/{serve,mails}.ts`, `e2e/home.test.ts`.

- [ ] The fake server honours the location, the period and the new filters.
      Each number is clicked and the list shows as many mails. Phone and computer,
      no violation of the CSP, nothing wider than the window.
- [ ] Screenshots, shown to the owner before the pull request.

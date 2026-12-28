# Mail Reader Screen Implementation Plan

> **For agentic workers:** steps use checkbox (`- [ ]`) syntax for tracking.
> Tests first. No review after each task: the end-of-branch agents review the
> whole branch (`CLAUDE.md`).

**Goal:** Open a mail from the inbox and read it, in a second pane on a computer
and in place of the list on a phone.

**Architecture:** The address holds the open mail (`?mail=<id>`). The inbox page
owns the two panes; its list moves to a component of its own. A state module,
without markup, loads the facts then the view, and drops late answers. The HTML
of the mail is only ever in an iframe that loads the server's document.

**Tech Stack:** Svelte 5, TypeScript, the components of `client/src/lib/ui`,
Vitest (browser mode) and Playwright.

**Spec:** `docs/superpowers/specs/2026-12-27-mail-reader-design.md`, section
"The screen", and the "Reader (#36)" and "Layout" sections of
`2026-12-24-ui-style-design.md`. The style is decided: do not reopen it.

**Needs:** `feat/mail-view` and `feat/image-proxy`.

## Global Constraints

- The iframe has `sandbox="allow-same-origin"` and nothing else, and its `src` is
  an address given by the server. Never `srcdoc`, never `{@html}`.
- Everything from a mail is text for the app: subject, names, reason, link text.
- Breakpoints: 600 px and 900 px. The list: 410 px, from 320 px to half of the
  window, kept under `unified-mailbox.list-width`.
- The controls are 44 px tall under 600 px, 38 px elsewhere. Tokens only, no
  literal colour (the white under a mail excepted) and no `style=` attribute.
- WCAG 2.2 AA: everything with the keyboard, a visible focus, states announced.
- Every string in English and French. Invented data only. End-to-end tests use
  the `expect` given by `eachBrowser`.
- Only read or unread as an action; no control for what does not exist yet.

## Review Focus

- Three mails opened quickly with `j`: the last one shows, whatever the order of
  the answers, and only it becomes read (Tasks 2 and 4).
- A mail opened from the middle of a long list on a phone, then Back: same row,
  same scroll, same focus (Task 3).
- A list that refreshes, or an "unread" filter, while its mail is open (Task 3).
- A copy on `http://` over Tailscale, where `navigator.clipboard` does not exist
  (Task 4).
- A mail 1,200 px wide with a fixed height of 100 % on a 360 px phone (Task 4).

---

### Task 1: Two panes

**Files:** create `client/src/lib/inbox/MailList.svelte` (the list, out of
`routes/inbox/+page.svelte`), `client/src/lib/inbox/Splitter.svelte`,
`client/src/lib/inbox/list-width.ts`; modify `routes/inbox/+page.svelte`,
`client/src/lib/ui/width.svelte.ts`.

**Produces:**

```ts
export const twoPanes: MediaQuery; // '(min-width: 900px)'
export const WIDTH = { usual: 410, min: 320 };
export function clampWidth(width: number, window: number): number; // up to window / 2
export function loadWidth(): number; // usual when absent or unreadable
export function saveWidth(width: number): void;
```

From 900 px each pane has its own scroll, under the navigation; below, the
window scrolls as today. What reads or sets `window.scrollY` (`mayRefresh`,
`refresh`) goes through the element that scrolls. The splitter is a
`role="separator"` with `tabindex="0"`, `aria-orientation`, `aria-valuenow`,
`aria-valuemin`, `aria-valuemax`, a label, and `aria-controls` on the list:
pointer capture, Left and Right by 16 px, Home and End, double click to 410 px.
Without an open mail the second pane says to choose one.

- [ ] First move the list without changing it: every existing test passes as it
  is. Commit: `refactor(client): give the list of mails its own component`.
- [ ] Tests: `clampWidth` at its limits and in a narrow window; a stored width
  that is not a number, storage that throws; the splitter with the pointer, each
  key, the double click, the width back after a reload; the list refreshes at
  its own top; no pane below 900 px; no sideways scroll at 900, 1100 and 1600 px.
- [ ] See them fail, implement, see them pass.
- [ ] Commit: `feat(client): show the inbox in two resizable panes`.

### Task 2: The state of the open mail

**Files:** create `client/src/lib/reader/reader.svelte.ts`,
`client/src/lib/reader/read-timer.ts`.

**Produces:**

```ts
type Facts = Schemas['MailDetailDto'];
type View = Schemas['MailViewDto'];
interface ReaderDeps {
	fetchFacts(id: number): Promise<Facts | 'missing' | null>; // null: failed
	openView(id: number): Promise<View | 'refused' | 'missing' | null>;
	now(): number;
}
function createReader(deps: ReaderDeps): {
	open(id: number | null): void;
	reload(): void; // mails_changed: the facts only
	retry(): void; // what failed
	loadImages(): Promise<void>;
	togglePlain(): void;
	readonly id: number | null;
	readonly facts: Facts | null;
	readonly state: 'closed' | 'loading' | 'ready' | 'missing' | 'failed';
	/** What fills the space of the mail. */
	readonly body: 'loading' | 'document' | 'text' | 'empty';
	/** Why the text shows in place of a document, if it does. */
	readonly notice: 'refused' | 'failed' | null;
	readonly source: string | null; // of the iframe
	readonly view: View | null;
	readonly images: 'none' | 'blocked' | 'shown';
	readonly plain: boolean;
};
/** Calls `done` after 1.5 s of visible page; the return value cancels it. */
function readTimer(done: () => void): () => void;
```

The view is asked for once the facts say `formatted`, 300 ms after the opening
when another mail was open, so that going fast through the list reads no
mailbox. `load_images` chooses `url_with_images` at once. `loadImages` asks for a
new view when the current one has expired. `reload` that turns `formatted` to
false drops the document at once. Any answer for a mail that is no longer open is
dropped. A mail in the state "missing from the mailbox" keeps its text, without
"Try again".

- [ ] Tests, with fake timers: each state of the spec's table; late answers in
  every order; the 300 ms; images allowed, blocked, expired; the switch, reset by
  the next mail; phishing set while open; the timer stopped by a hidden page and
  starting again, cancelled by closing.
- [ ] See them fail, implement, see them pass.
- [ ] Commit: `feat(client): load the open mail and its view`.

### Task 3: Opening, closing, coming back

**Files:** modify `client/src/lib/inbox/filters.ts` (nothing about `mail` goes in
`Filters`), `MailList.svelte`, `list.svelte.ts`, `Shortcuts.svelte`,
`routes/inbox/+page.svelte`, `routes/+layout.svelte`,
`client/src/lib/nav/`; create `client/src/lib/reader/address.ts`.

```ts
export function openMail(search: URLSearchParams): number | null; // a positive integer
export function withMail(search: string, id: number | null): string; // keeps the filters
```

- A click on a row (not while selecting, not on its button), `Enter` and `o`
  open it. The first opening adds to the history; going to another mail in two
  panes replaces the entry; the back button of the screen goes back in the
  history when the entry before is the list, otherwise replaces.
- `j` and `k` open while a mail is open in two panes. `Escape` leaves the
  selection first, then closes the mail. The shortcuts window lists the new
  keys.
- The open row has `aria-current="true"` and `--sel`. It stays where it is while
  open, even when a refresh or an "unread" filter would take it out, and the
  count of mails stays the server's.
- `Enter`, `o`, and any opening in one pane, move the focus to the subject;
  closing gives it back to the row. A click, `j` and `k` leave it in the list.
- In one pane the list stays in the document, hidden, and the window goes back
  to where it was. On a phone the navigation leaves its place to the actions.
- A change of filter closes the mail in one pane and leaves it open in two.

- [ ] Tests for each line above, the keys from inside the list and the reader,
  and an address opened directly, with an `id` that is not one.
- [ ] See them fail, implement, see them pass.
- [ ] Commit: `feat(client): open a mail from the inbox`.

### Task 4: The mail

**Files:** create in `client/src/lib/reader/`: `Reader.svelte`, `Facts.svelte`,
`MailFrame.svelte`, `LinksPanel.svelte`, `copy.ts`; modify
`client/messages/*.json`, `client/e2e/serve.ts`, `client/e2e/mails.ts`,
`client/README.md`, the gallery if a component joins `lib/ui`; create
`client/e2e/reader.test.ts`.

- **Facts:** a `<dl>`, in the order of the spec; the label above its value below
  600 px. Subject in an `<h1>`: 30 px, 26 px on a phone.
- **Warning:** above the facts, `role="note"`, icon and text. The note for a
  mail missing from the mailbox is beside it.
- **`MailFrame`:** props `source`, `title`, `onkey`, `onlink`. After `load`, its
  height is that of the document's root (`getBoundingClientRect` and
  `scrollHeight` over the zoom), measured again when its width, its images or its
  body change; `zoom` from 1 to 0.6, then the frame's own space scrolls sideways.
  Keys pressed inside go to `onkey`; a click on `a[title]` calls `onlink` with
  the address. A new source makes a new iframe, so that the history gains
  nothing.
- **Above the mail:** "Load images (n)", "Links (n)", "Plain text" or
  "Formatted", each only when it means something.
- **Links panel:** the `Panel` of `lib/ui`; text, whole address, Copy. `copy.ts`
  uses `navigator.clipboard`, or a hidden field and `execCommand` without it,
  and says whether it worked. No link to follow.
- **Read or unread** in its final place; `readTimer` marks as read under the
  conditions of the spec, once per opening.
- **`serve.ts`** answers the three new routes with the headers of the real
  server, copied from the Rust tests.

- [ ] Component tests: each state of the spec's table; the facts of a sent, an
  unsorted, a locked and a phishing mail; a sender without a name, without an
  address; a subject of 300 characters without a space; the two ways to copy,
  and the failure.
- [ ] End-to-end tests, in the three browsers: open, read after 1.5 s, close; a
  hostile document (script, form, link, outside image) runs and requests
  nothing; images on demand and at once; a link opens the panel; keys from
  inside the mail; the height of a long mail; the wide mail of "Review Focus";
  no violation of our page's policy; no sideways scroll at 360 px; dark mode
  with a white mail.
- [ ] See them fail, implement, see them pass.
- [ ] README: "Reader", next to "Inbox".
- [ ] `mise run ci`.
- [ ] Commit: `feat(client): read a mail`.

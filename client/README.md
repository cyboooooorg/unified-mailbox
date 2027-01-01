# Unified Mailbox web client

The web client of Unified Mailbox: a SvelteKit single-page app in TypeScript
(no server rendering). It only talks to the server's HTTP API, through types
generated from `api/openapi.json`, and the Rust server serves its build (see
"Web client" in the repository README).

Its screens:

- `/pair`: pairing code and device name, the name suggested from the browser, in
  the language of the app.
- `/`: Home: the one-time codes just received, what needs attention, what is to
  be read, what was sorted alone; see [Home](#home).
- `/inbox`: the mails of every account in one list, newest first, with filters,
  read and unread, a selection and keyboard shortcuts; see [Inbox](#inbox).
- `/settings`: appearance, language, accounts, the sync (its pause, a full
  resync, the mails gone from a mailbox), tags, the paired devices, which
  can be revoked and paired from there, and the system status (server health,
  event stream, running jobs); see [Settings](#settings).
- `/settings/audit`: the audit log, who changed what, by day; see
  [Audit log](#audit-log).
- `/settings/tag`: creates a tag, or edits or deletes one (`?key=<key>`); see
  [Tags](#tags).
- `/settings/accounts/imap`: connects a Proton Mail (`?kind=proton`) or
  another IMAP mailbox (`?kind=other`), or reconnects one (`?account=<id>`).
- `/accounts/oauth?result=<outcome>`: where the server sends the browser after
  a consent page.

An unpaired browser is sent to `/pair`, except from `/accounts/oauth`, and a paired one away from it.

The look follows
[the visual style](../docs/superpowers/specs/2026-12-24-ui-style-design.md);
see [Components and appearance](#components-and-appearance).

## Prerequisites

Node, installed by `mise install` at the repository root (version pinned in
`mise.toml`).

## Scripts

Run from `client/`:

| Script                     | What it does                                                                                                                   |
| -------------------------- | ------------------------------------------------------------------------------------------------------------------------------ |
| `npm ci`                   | Installs the pinned dependencies.                                                                                              |
| `npm run dev`              | Dev server; `/api` is proxied to `http://127.0.0.1:8000` (`API_PROXY_TARGET` changes it).                                      |
| `npm run build`            | Builds the static app into `build/`, to serve with `CLIENT_DIR`.                                                               |
| `npm run generate`         | Regenerates `src/lib/api/schema.d.ts` after `mise run openapi`.                                                                |
| `npm run messages`         | Compiles `messages/*.json` into `src/lib/paraglide/` (also run by `prepare` and `check`).                                      |
| `npm run check`            | `svelte-check` (types).                                                                                                        |
| `npm run check:contract`   | Fails when `schema.d.ts` is stale.                                                                                             |
| `npm run check:csp`        | Fails unless the built page has a hashed CSP without `'unsafe-inline'` (`scripts/csp.mjs`).                                    |
| `npm run lint`             | Prettier and ESLint.                                                                                                           |
| `npm run browsers:install` | Installs the test browsers; run it again after an update of Playwright. On Linux, `-- --with-deps` adds their system packages. |
| `npm test`                 | Vitest: plain modules in Node, components in Chromium, Firefox and WebKit.                                                     |
| `npm run build:gallery`    | Builds the page of every component into `e2e/gallery/dist/`.                                                                   |
| `npm run test:e2e`         | Builds the gallery, then checks it and the built app under the app's CSP, in the three browsers.                               |

## Layout

- `static/theme.js`: the appearance, applied before the first paint.
- `src/routes/`: the screens (`+layout.svelte` holds the sign-in redirects, the
  navigation, the event stream and the messages, `pair/` the pairing page,
  `inbox/` the list of mails, `statistics/` the statistics, `settings/` the settings and the IMAP form,
  `accounts/oauth/` the end of a consent, `settings/tag/` the page of a tag,
  `settings/audit/` the audit log).
- `src/lib/ui/`: the tokens, the base styles and the components.
- `src/lib/theme/`: typed access to `static/theme.js`.
- `src/lib/nav/`: the navigation, and the title of the tab with its unread count.
- `src/lib/home/`: the filters of each number of Home, what loads them, what the
  sentence and the warnings may say, the screen.
- `src/lib/statistics/`: the filters of each number of Statistics, what loads them,
  the chart, the section about Claude.
- `src/lib/audit/`: the filters of the audit log and their address, its pages
  and new entries, the words of an entry, its row, the history of one mail.
- `src/lib/accounts/`: starts a consent, follows the removals to their end,
  the rules of the IMAP form, where the mails gone from a mailbox stand.
- `src/lib/sync/`: follows the last full resync and keeps its result.
- `src/lib/inbox/`: the filters and their address, the list and how it follows
  the server, the row of a mail, the Filters panel, the separator of the two
  panes and the width it keeps.
- `src/lib/moves/`: the moves of mails: their rules, their jobs, their buttons.
- `src/lib/reader/`: the open mail: its address, what loads it, its screen.
- `src/lib/settings/`: one component per section of Settings, and the rules of
  the page of a tag (`tags.ts`: the palette, what is sent, the name clash).
- `src/lib/api/`: the typed client, the error messages, the generated types.
- `src/lib/auth/`: the token store, the session, the device name rules.
- `src/lib/events/`: the event stream reader, and the hub that shares it between
  the screens.
- `src/lib/status/`: keeps the job, device and account lists right while a load
  and the event stream race (drops older responses, replays the events a load
  missed), follows a job to its end (`follow-job.ts`), and gives a screen loaded
  whole what keeps it right (`live.svelte.ts`).

## Components and appearance

- **Tokens.** `src/lib/ui/tokens.css` holds the colours of the three palettes,
  light and dark, and the density. A component uses these variables only, never
  a literal colour. `--danger` is for phishing only, not for errors.
- **Appearance.** `static/theme.js` alone reads, applies and stores it
  (`localStorage`, key `unified-mailbox.appearance`, per device). `app.html`
  loads it before the first paint: the CSP allows no unhashed inline script. It
  sets `data-palette`, `data-mode` and `data-density` on the root, and follows
  the device in "same as the device". Components use `theme` from
  `src/lib/theme/theme.svelte.ts`. A new palette goes in both files;
  `tokens.test.ts` compares them and checks the contrasts.
- **Components.** A screen imports from `src/lib/ui` (`index.ts`), never from
  Bits UI, which only backs `Menu`, `Panel`, `Dialog` and `Tooltip`. Their
  content uses the `child` snippet without `{#if open}`: Bits UI removes it
  itself, and removing it first leaves the page locked.
- **Messages.** `messages.show('Archived.', { undo })` shows a message for 8
  seconds. The time stops while the pointer or the focus is on it.
- **Tooltips.** Only where the pointer can hover: a tooltip never holds anything
  the accessible name does not say.
- **Icons.** Lucide, imported one by one:
  `import Archive from '@lucide/svelte/icons/archive'`.
- **Widths.** Under 600 px the navigation is at the bottom, after the page in
  the document too, a panel or a menu is a sheet, and controls are 44 px tall
  instead of 38 px.
- **Navigation.** The layout gives `Nav` the screens that exist: add a new one
  to its `items`.
- **Style attributes.** The Content-Security-Policy has no `style-src`, so there
  is no literal `style=` attribute (ESLint refuses it) and no injected style.
  `style:` directives work, since Svelte applies them from script. The one
  exception is the attribute of SvelteKit's route announcer, which
  `style-src-attr` allows by its hash; when an update of SvelteKit changes the
  attribute, `npm run check:csp` fails and gives the new hash to put in
  `vite.config.ts`.

To see every component, run `npm run build:gallery`, then
`npx vite preview --config e2e/gallery/vite.config.ts`. The gallery is not part
of the app. Add each new component to it: `e2e/ui-csp.test.ts` uses it.

## Tests

- `*.test.ts`: plain modules, run in Node.
- `*.svelte.test.ts`: components, run by Vitest's browser mode in headless
  Chromium, Firefox and WebKit. A real browser is needed for focus and
  placement. `$app/*` modules, the API and the session are replaced with
  `vi.mock`; `getByText` and `toHaveTextContent` match the whole text. Fake
  timers move on their own during a browser action: leave seconds of margin.
- `e2e/*.test.ts`: the built app, served with a fake API (`e2e/serve.ts`) and
  driven by Playwright in the three browsers. This is where the real policy
  applies: a test collects the CSP violations of the page. Use the `expect`
  that `eachBrowser` gives, not the one of `vitest`: the browsers run at the
  same time. Run `npm run build` first.
  The mails and the tags of the fake server can be changed, and each server has
  its own (`e2e/tag-store.ts` answers as the server's tag routes, as far as the
  tests reach): a test that changes them starts its own.

`npx vitest --project unit` or `--project browser` runs one kind.

## Settings

Each part loads on its own, and a failure shows in that part only. The accounts,
the devices, the jobs and the tags follow their events (`tags_changed` for the
tags), and everything is loaded again at each reconnection.

### Devices

The section lists the current device first. "Revoke" asks before it acts,
"Pair a device" shows a code. The
[design](../docs/superpowers/specs/2026-12-31-devices-screen-design.md) says
what each must tell. What matters when changing it:

- The pairing code is a secret. `PairDeviceDialog.svelte` is mounted for one
  opening only, so the code lives in that component alone and an answer that
  comes after the dialog closed reaches nothing. Do not store it, log it, put
  it in an address or keep the dialog mounted.
- The dialog learns of a pairing from the list: `device_paired` reloads it, and
  a device whose id was not there at the opening closes the dialog.
- The code lasts `expires_at` minus the `Date` of the answer, so a browser whose
  clock is wrong still shows it for the right time. The timer is armed again if
  it fires early, and the clock is read again when the page becomes visible, as
  timers sleep in a hidden tab.
- No event says that a device was seen again: the section asks for the list
  each minute while the page is visible.
- Revoking the current device signs out without waiting for the event stream.

### The import of the history

Each account has a checkbox for the import of its history (older mails, archive
and folders). `src/lib/i18n/history.ts` turns `history` and the running
`history_index` job into words; a new error code of the server shows a general
message until it is added there. The server sends `accounts_changed` when a pass
starts and ends, and the progress comes from the `job` events.

### Sync

`SyncSection.svelte`, at `/settings#sync`, where Home leads. The
[design](../docs/superpowers/specs/2026-12-31-sync-controls-design.md) says
what it must tell. What matters when changing it:

- `src/lib/sync/resync.svelte.ts` follows the newest `resync` job, whichever
  device asked for it. Its id is kept per device (`localStorage`, key
  `unified-mailbox.resync`), so the result is still there on the next visit; a
  job that the server no longer knows is forgotten.
- `src/lib/i18n/resync.ts` turns the counters into words. A new counter of the
  server shows nowhere until it is added there.
- `confirm_prune` accepts every suspended account at the number the server knows
  then: the dialog reads the accounts itself, and shows what it read.
- No event says that `prune` changed: the end of a `resync` job reloads the
  accounts, and Home loads again on the events of these jobs.

### Sorting, and the simulation badge

`src/lib/mode/mode.svelte.ts` holds the mode of the server (`GET` and
`PUT /settings/mode`) for the whole app. The layout starts it with the session;
it reads the mode again at each `settings_changed` and at each reconnection, and
keeps the last known one when a read fails.

- `SimulationBadge` (`src/lib/nav/`) shows in simulation only, and leads to
  `/settings#sorting`: in `Nav` from 600 px, in a strip above the page under
  that, an open mail included. `--top-strip` is the height of that strip, for a
  screen as tall as the window.
- Going active asks first, and `mode.choose('active')` sends the `confirm` the
  server wants: call it only once the user has agreed.
- The [design](../docs/superpowers/specs/2026-12-31-mode-screen-design.md) says
  what the dialog must tell.

### Tags

The section lists the tags in the order of the server, each row leading to
`/settings/tag?key=<key>`; "New tag" leads to the same page without `key`. The
[design](../docs/superpowers/specs/2026-12-30-tags-screen-design.md) says what
the page holds. What matters when changing it:

- A default tag the user has not edited has no stored texts: the page shows the
  translated ones, and sends `null` for a text left as such, so that it still
  follows the language.
- A name is refused when another tag shows it in either language, as the search
  matches both, "Original texts" included. A name left as it was is not judged.
- What is typed does not follow `tags_changed`. The tags are read again when the
  delete dialog opens, for its counts and its choices.
- Before it opens a tag, the section marks its own entry of the history
  `/settings#tags`. Cancel, Save and Delete then go back in the history, so the
  page of the tag leaves no entry; opened directly, they replace it with
  `/settings#tags`.
- "See its mails" leads to the list filtered by the tag (`tagSearch` in
  `src/lib/inbox/filters.ts`). The filters cannot say "everywhere but the trash":
  for spam it looks in the inbox, the archive and the junk, which leaves the
  folders out; for any other tag it looks everywhere but the junk (and the sent
  mails). The list may then hold fewer mails than the count.

### Audit log

The last section of Settings leads to `/settings/audit`. The
[design](../docs/superpowers/specs/2026-12-31-audit-log-screen-design.md) says
what it shows. What matters when changing it:

- **Sentences.** `SENTENCES` in `src/lib/audit/sentence.ts` has one per resource
  and action: an action added to the contract fails `npm run check` until it has
  its entry. A new one also goes in the table of `sentence.test.ts`. What the
  client does not know (a code, a field, a detail) shows as it is.
- **The address** holds the choice of who and the filters
  (`src/lib/audit/address.ts`), and is replaced, never added to the history.

  | Parameter    | Values                                                      |
  | ------------ | ----------------------------------------------------------- |
  | `who`        | `claude`, `mailboxes`, `server`, `all`; absent for the user |
  | `q`          | a text of 200 characters at most                            |
  | `resource`   | a resource of the contract                                  |
  | `account`    | an account id                                               |
  | `from`, `to` | days such as `2026-12-24`, both included                    |

- **Show more** is one button, marked `aria-disabled` while it loads, so that it
  keeps the focus.
- **New entries.** No event says that the log grew: any event, a new connection
  or the return to the page reads the newest page again, once per 800 ms
  (`src/lib/audit/log.svelte.ts`).
- **The history of one mail** opens from the menu of the open mail
  (`src/lib/audit/HistoryDialog.svelte`,
  [design](../docs/superpowers/specs/2026-12-31-mail-history-design.md)): the
  same entries (`AuditEntries.svelte`), whose sentences say "this mail"
  (`thisMail` in `tell`).

## Home

- **A number and its list.** `src/lib/home/numbers.ts` gives the filters of each
  number. The request that counts (`toQuery`) and the link that opens the inbox
  (`toSearch`) both come from them, so the list shows as many mails as the number
  said. A new number starts there.
- **The sentence.** `src/lib/home/sentence.ts` says that nothing needs attention
  only when the server knows it: not while mails wait to be sorted or could not
  be, an account is out of reach, the sync is paused, the last load failed (15
  seconds without an answer count as a failure), or the event stream has been
  down for 5 seconds: nobody would say that a mail arrived.
  With nothing new, it says how many mails wait for the user's reply.
- **To reply and waiting.** The five newest mails of each, absent when empty, with
  a button that settles. Home has no list to put a mail back in:
  `src/lib/home/settling.svelte.ts` hides what was settled until a load asked for
  after the answer, and sends its requests one after the other.
- **The warnings.** `warningsOf`, in the same file, sets apart what asks for an
  action (an account to connect again, phishing, a paused sync, mails gone from a
  mailbox to confirm), one line each, from what is only good to know (an account
  out of reach, mails that wait or could not be sorted), gathered in one line that opens in place. A new warning
  goes in one of the two, and one to know also needs its few words
  (`home_warn_short_…`).
- **Freshness.** Home loads whole or not at all: half of it could say that nothing
  is left. It loads again on `mails_changed`, `tags_changed`, `accounts_changed`
  and `sync_changed` (once for the changes of the same 800 ms), on the events of
  a full resync, on a new connection, on the return to the page, and when the day changes. After a
  failure the last numbers stay, with an error.
- **One-time codes.** `src/lib/home/Codes.svelte` shows the codes just received
  above the rest, which loads apart: when one fails, the other still shows. The
  sender's domain always stands beside the name, which proves nothing. A code
  leaves at its end without a request, on the server's clock. Without a clipboard
  (an `http:` address), the copy goes through a hidden field; refused, the code
  is selected. While Home is on screen, `src/lib/home/codes.svelte.ts` sends
  `POST /api/v1/sync/watch` every minute, so that the server reads the mailboxes
  every 15 seconds.
- **The title of the tab** starts with the unread mails of the inbox, on every
  page of a paired browser. A page sets its title with
  `src/lib/nav/PageTitle.svelte`, never with a `<title>` of its own.

## Statistics

`/statistics`, opened from the end of Home, which stays the current entry of the
navigation.

- **A number and its list**, as on Home: `src/lib/statistics/numbers.ts` gives the
  filters. The chart is one count for each of the seven days of the device, so its
  numbers are those of the list, clock changes included.
- **The chart.** One gray column per day, then a bar per tag, in its colour, with
  its part of the total and its number. Choosing a day narrows the bars to it. The
  name is above the bar: the user picks the colours of the tags, which may look
  alike, and a finger opens no tooltip.
- **Senders.** Their address is always shown: a name proves nothing.
- **Mails left out.** The numbers of the received mails and of the senders leave out
  the mails the user left out of the statistics (see Inbox). "Include the 12 mails
  left out" counts them again; the box shows only when the last 30 days have some.
  The choice is kept on the device (`src/lib/statistics/included.ts`). While they
  are out, the links carry `statistics=counted`, so that a list has as many mails
  as its number. "Archive all" takes them all the same.
- **Claude.** What the month cost in dollars, or how much of the subscription is
  used, which the server knows only once a mail was sorted since its start.
- **Archive all**, beside each of the top senders (`ArchiveAll.svelte`), before the
  number, which stays in the column of the other sections: it asks
  the server for the number of mails in the inbox, then for a confirmation. The
  locked mails stay. It can be undone as any other move.
- **Freshness.** `createLiveScreen` (`src/lib/status/live.svelte.ts`), shared with
  Home.

## Inbox

- **Panes.** From 900 px, the list and the open mail are side by side and scroll
  apart; below, one pane, and the window scrolls. The list is 410 px wide, from
  320 px to half of the window: the separator moves with the pointer or with
  Left, Right, Home and End, and a double click brings back 410 px. The width is
  kept per device (`localStorage`, key `unified-mailbox.list-width`). Settings,
  Appearance, offers the same width as Narrow (320), Usual (410) or Wide (560),
  for who cannot drag. A page of
  panes marks its `<main>` with `data-panes`, and the layout gives it the height
  of the window.
- **Filters.** The address holds them, so a link or Back restores them:
  `src/lib/inbox/filters.ts` reads it (`parseFilters`), writes it (`toSearch`)
  and makes the query of `GET /api/v1/mails` (`toQuery`). `/inbox` alone is the
  inbox with spam hidden; asking for junk, the spam tag or phishing shows it. A part that cannot be read is ignored, and
  `date` wins over `from` and `to`. A chip shows each filter: outlined for the
  two that are there from the start (`isStarting`), filled for those the user
  added, and plain text for "Everywhere", which cannot be removed.

  | Parameter                  | Values                                                                                          |
  | -------------------------- | ----------------------------------------------------------------------------------------------- |
  | `in`                       | `inbox`, `archive`, `junk`, `sent`, `trash`; `everywhere` or `folders` for none                 |
  | `folder`                   | `<account id>:<path>`, its subfolders included                                                  |
  | `is`                       | `unread`, `to_reply`, `waiting`, `locked`, `muted`, `gone`, `phishing`, `tagged`, `sort_failed` |
  | `tag`, `untagged`          | the key of a tag; `1` for mails without a tag                                                   |
  | `account`                  | an account id                                                                                   |
  | `sender`                   | one exact address                                                                               |
  | `q`                        | a text searched; repeated, each one narrows                                                     |
  | `by`                       | a part of a sender's name or address; repeated, each one widens                                 |
  | `statistics`               | `counted`, or `left-out` for the mails left out of the statistics                               |
  | `date`, or `from` and `to` | `today`, `2d`, `7d`, `30d`; days such as `2026-12-24`, both included                            |
  | `spam`                     | `shown`                                                                                         |

  A mail is to reply or waits for a reply, never both: `withState` takes one
  state off when the other is chosen, and an address with both keeps `to_reply`.
  Choosing `waiting` turns "Inbox" alone into "Everywhere", as no mail of the
  inbox can wait.

- **Search.** `Enter` turns the line of the field into chips, or says what it did
  not understand and changes nothing: `src/lib/inbox/search.ts` (`applySearch`)
  reads the operators, in French and in English whatever the language of the
  screens. The first text or sender searched turns "Inbox" alone into
  "Everywhere". The operators and their values are in the
  [spec](../docs/superpowers/specs/2026-12-30-search-design.md); the "?" of the
  field shows them. A new operator is added to `OPERATORS` and `readers`, a new
  state to `STATES`, and both to `SearchHelp.svelte`.
- **Conversations.** "Group by conversation", in the bar, makes one row of the
  mails of a conversation (`GET /api/v1/conversations`, with the same filters).
  It is off at first and kept per device (`src/lib/inbox/grouping.ts`, key
  `unified-mailbox.grouped`). The row shows its newest mail, who wrote and how
  many mails the whole conversation has. The list still holds mails, each with
  its own state (`list.svelte.ts`): `items` is the newest one of each row,
  `mailsOf` gives those of a row and `rowOf` the row of a mail. An action on a row
  applies to all its mails, those that the filters chose; one from the open mail
  applies to that mail only, and the next one of its conversation opens in its
  place.
- **Opening a mail.** The address holds it (`/inbox?mail=<id>`, next to the
  filters; `src/lib/reader/address.ts`). A click, `Enter` or `o` open a row. The
  first opening adds an entry to the history, the next mails replace it, so one
  Back closes. Beside the list, `j` and `k` open the next and previous mails; in
  one pane the mail takes the place of the list, which stays in the document,
  and on a phone the navigation leaves its place. The open row stays in the list
  while it is open, even once read under the "unread" filter. Each `j` or `k`
  pressed while a mail is on its way counts: the page then goes straight to the
  last mail asked for.
- **Following the server.** `mails_changed` is grouped for 800 ms. The list then
  refreshes by itself at its top, with one page loaded and no selection; anywhere
  else it only offers to, and only when what is on screen changed.
- **Read and unread.** Shown at once, and put back when the mailbox refuses. One
  mail uses `PUT /mails/{id}/read`; a selection is a job, and can be undone for 8
  seconds.
- **Moving mails.** Archive, trash, junk or back to the inbox: from the row
  (archive only), the open mail and a selection.
  `src/lib/moves/moves.ts` holds the keys, what is said, and which moves apply
  to a mail (`applies`, the same rule as the server's `UserMove::skips`); a
  button that applies to none is disabled, never removed. `list.move` shows the
  move at once: a mail leaves the list when the filters no longer show its new
  place, or else its row names it. It comes back when the mailbox refuses, and
  the list is read again when the server cannot say which mails failed. When the
  open mail leaves, the next one takes its place, or the list in one pane. The
  keys move the selection if there is one; the buttons of the open mail are about
  it alone. Undo
  stays for 8 seconds, and works while the job runs: the server knows where each
  mail was. More than 1,000 mails go in several jobs, undone together.
- **Locking.** "Lock" or "Unlock" is in the "…" menu of the open mail and of the
  selection, and on the row (on hover, or once Tab reaches it: the buttons of a
  row lie over its end, and take no width from its text). A selection locks as long as one
  of its mails is not locked; `src/lib/moves/locks.ts` leaves out the mails already
  in that state, which Undo then leaves alone. The server holds the lock whatever
  the mailbox answers: a message says when the mailbox does not have it yet, or
  cannot store it. The padlock comes back as it was only when the server refuses.
  Under the "Locked" filter an unlocked mail leaves, unless it is open.
- **Muting.** "Mute the conversation" or "Unmute the conversation" is in the "…"
  menu of the open mail only: a selection has no conversation, and the key does
  nothing with one. The server archives what the conversation has in the inbox
  and answers with those mails and their job, which `list.move` then follows as
  a move of its own. The bell shows at once on the mail, and on the others once
  the server has answered; the client does not know which mails make a
  conversation, so those that were not archived follow at the next refresh. Undo
  unmutes first, then puts the mails back, and says which of the two failed.
  Unmuting has no Undo: muting again would archive mails put back in the inbox.
  One request is sent at a time, and its message, which waits for the answer,
  leaves the Undo of a later action on screen and comes after it.
  The "Muted" filter, with the place "Everywhere", finds them again.
- **Correcting.** In the open mail, "Filed under" is a button that opens the
  tags, the current one ticked; so do the key `l` and "Change tag" in the "…"
  menu, which also has "Report as phishing" or "Not phishing" and "Confirm spam".
  The phishing warning has its own "Not phishing". A selection only has "Confirm
  spam", for its mails of the junk that are not confirmed. No correction moves the
  mail, and the message says so where one may expect it. `list.correct` sends the
  corrections of a mail one after the other, so that the last one holds; Undo
  sends back what the server says it replaced, or the opposite request for the
  mails it says it changed. A mail that the filters no longer show leaves the
  list, unless it is open: the row kept for it then follows what the reader reads
  (`list.learn`).
- **Always accepting a sender.** "Always accept the sender" is in the "…" menu of
  the open mail only, disabled when the sender is not verified, when the mail is
  flagged as phishing, and on a mail the user sent (`mayTrust` in
  `src/lib/moves/trust.ts`). `TrustSender.svelte` asks the server what it would do,
  then the user, with the domain or the address and the number of mails that
  leave the junk. `trust` in `MailList.svelte`
  sends the request and `list.move` follows the job of the server, as for a mute:
  the open mail leaves the junk at once, and the others, which the client does
  not know, at the next refresh. Undo is one request: the server puts the mails
  back and stops trusting the sender.
- **Leaving out of the statistics.** "Leave out of statistics" or "Count in
  statistics" is in the "…" menu of the open mail and of the selection, without a
  key. A selection leaves out as long as one of its mails is counted; the mails of
  the sent folder, which no number counts, are left alone
  (`src/lib/moves/left-out.ts`). The open mail says it, its row does not. The
  "Statistics" filter (`statistics=counted` or `statistics=left-out`) finds them
  again. As for "Confirm spam", the server says which mails changed, and Undo is
  for those only (`sendSome` in `MailList.svelte`).
- **Following up.** The server says which mails are to reply and which wait for a
  reply; `followUpOf` (`src/lib/moves/follow-up.ts`) only stops showing a state
  that a choice made here ended, such as a mute. "Handled" or "Stop waiting" is
  in the open mail and in the "…" menu, there only when a mail is in one of the
  states, and on Home. The server settles the earlier mails of the conversation
  too and names them: Undo sends them all back, by 1,000 at most (`settle` in
  `src/lib/moves/jobs.ts`).
- **Keyboard.** `j`, `k`, the arrows, `Enter`, `o`, `x`, `u`, `e` (archive), `#`
  or `Delete` (trash), `!` (spam), `i` (inbox), `v` (lock), `m` (mute the
  conversation), `d` (nothing more to reply or to wait for), `l` (the tags of the open mail), `/` (search), `z` (undo), `Escape` and `?` work while the focus is in the
  list, which has one stop for Tab. From the open mail, all but `Enter`, `o` and
  `x` work too; the arrows scroll it. They work as well once a press on the text
  of the mail has left the focus nowhere, but not from a field, a menu or a
  panel. `j` from a mail that the list does not show opens its first one.
  Closing a mail gives the focus to its row, scrolled into view if need be.
  While a mail is on its way, a key is for that one, the last asked for, wherever
  the focus is (`askedId` in `MailList.svelte`): `j` then `e` archives the next
  mail and opens the one after, and `Escape` closes it as soon as it is there.
  `l` does nothing until the mail is on screen, nor do the keys that act on a mail
  when the list does not hold it (one of the conversation). The buttons of the open mail act on
  the mail they are shown with.

## Reader

`src/lib/reader/`. The open mail shows its facts first, read from the index
(`GET /api/v1/mails/{id}`), then its document (`POST /api/v1/mails/{id}/view`).

- **State.** `reader.svelte.ts` holds what is loaded and drops the answers of a
  mail that was left. After another mail, the view is asked for 300 ms later, so
  that going fast through the list reads no mailbox. `mails_changed` reads the
  facts again, not the document, which leaves at once if the mail may no longer
  be shown as HTML.
- **The mail** is only ever in an iframe (`MailFrame.svelte`) with
  `sandbox="allow-same-origin"` and no script, whose `src` is the address the
  server gave: no `srcdoc`, no `{@html}`. The frame is as tall as its content,
  scaled down to 60 % when wider than its space, and stays white in every mode.
  It is measured at each frame for 3 s, then four times a second at most
  (`pace.ts`). Its keys reach the app, and a click on a link opens the Links
  panel. An address that gives no document (aborted, or the empty 404 of a view
  the server has forgotten) leaves the text, a message and "Try again", which
  asks for a new view.
- **Text from a mail** is isolated where it shows (`<bdi>`), so that none turns
  its neighbours round. Names and addresses also lose their bidirectional
  controls, through `withoutBidi` (`src/lib/i18n/bidi.ts`).
- **Remote images** are asked for, unless the sender is trusted. "Load images"
  asks for the view again first, which gives the server new time to fetch them.
- **Links** are never clickable: the panel gives each address to read and copy,
  with a hidden field where `navigator.clipboard` does not exist (`http:`). A
  clicked link that the list does not hold (it stops at 200) shows apart, at the
  top.
- **Attachments** (`AttachmentList.svelte`, `attachments.svelte.ts`) are asked
  for beside the view, 300 ms later too after another mail, and again once the
  server (`reader.formatted`, not a correction still on its way) says that the
  mail turned dangerous. "Download" asks the server for a temporary address and
  lets the browser save it, through a link with `download`: a refused address is
  a failed download, not a page in place of the app. A file with a warning opens
  a dialog first; the server refuses it without the user's answer, also when the
  list did not know the warning yet.
- **Conversation** (`Conversation.svelte`, `conversation.svelte.ts`): the other
  mails of the exchange, oldest first, below the open one, from two mails on
  (`GET /api/v1/mails/{id}/conversation`). It is asked for once the facts are
  there, and again on `mails_changed`; a reload that fails keeps what is shown. A
  line of the facts leads to it, since a long mail would hide it. Choosing a mail
  opens it in the reader, with an entry of the history: Back returns to the one
  before, while closing goes back to the list over all of them
  (`page.state.aboveList` counts them; `aboveMail` when the open mail came from
  an address, such as a link of Home, with no list below it).
- **Read** after 1.5 s of visible page, once per opening; not for a mail missing
  from the mailbox or in the trash.

The fake server of the end-to-end tests (`e2e/serve.ts`, `e2e/contents.ts`)
answers these routes with the headers of the real one, copied from
`mail_views.rs` and `attachments.rs` in `server/crates/http/src/`: change both
together.

## API client and session

- `src/lib/api/client.ts` builds the typed `openapi-fetch` client from the
  generated `paths`. It sends the device token as a bearer header to the same
  origin only, and on a 401 (except from `/api/v1/pairing`) clears the token
  and signs out.
- `src/lib/api/app.ts` is the app-wide `api`; `src/lib/auth/session.svelte.ts`
  holds the session state. The token lives in `localStorage` under
  `unified-mailbox.token`.
- `src/lib/api/errors.ts` maps each server error code to a translated short
  message; adding a code to the contract fails `npm run check` until it has one.

## Event stream reader

`src/lib/events/stream.ts` exports `connectEvents`, which follows the server's
event stream (`GET /api/v1/events`, see "Jobs and events" in the repository
README). It does not depend on Svelte: `fetch` and the timer functions are
injected, so the tests drive it with a fake `fetch` and fake timers.

- It sends the device token as a bearer header (never in the URL), read from
  the `TokenStore` again on every attempt, and parses the stream with
  `eventsource-parser`, reset for each connection.
- On every connect and reconnect, and on every `resync` event, it calls
  `onConnect`: the page reloads what it shows, since events only tell what
  changed since. Every event of the contract then goes to `onEvent` (a type
  the server adds fails `npm run check` until `KNOWN_TYPES` lists it).
  Invalid JSON and unknown types are logged without their payload and
  ignored, so a newer server does not break an older client.
- After the end of the stream, a network error or any status other than 2xx
  and 401, it waits the reconnect delay (3000 ms until the server sends a
  `retry` field) and reconnects.
- A 401, or no token left to send, stops it for good and calls
  `onUnauthorized` (sign-out).
- A watchdog aborts the request and reconnects after 45 s without a byte
  (three missed pings), from the request on: it covers the wait for the
  headers too.
- Aborting the `signal` ends the request and any pending reconnect; the
  returned promise resolves once the reader has stopped. `onState` reports
  `connecting`, `connected`, `reconnecting` and `stopped`.

```ts
const controller = new AbortController();
void connectEvents({
	tokens: session.tokens,
	onConnect: reload,
	onEvent: (event) => console.log(event.type),
	onUnauthorized: () => session.signOut(),
	signal: controller.signal
});
```

`src/lib/events/hub.svelte.ts` opens it once for the whole app: the layout calls
`events.start` while the browser is paired, and a screen calls
`events.subscribe({ onConnect, onEvent })` in `onMount`, which returns what
unsubscribes. `events.state` is the state of the stream: a screen that loads only
on connect also loads when it is already `connected`.

On connect, Settings reloads health, devices, accounts, the sync, tags and jobs; `job` events add,
update or drop a running job, `device_paired` and `device_revoked` reload the
devices, and
`accounts_changed` and `sync_changed` reload the accounts (the time of the last
sync changes without an `accounts_changed`); `sync_changed` reloads the sync too. `src/lib/accounts/removals.ts`
follows a removal from the `job` events, and asks `GET /jobs/{id}` when it may
have missed the end. A `resync` is
already handled by the reader (it calls `onConnect`), so the page does not
reload again on it.

## Translations

Messages are compiled by [Paraglide](https://paraglidejs.com) (`@inlang/paraglide-js`
3.x) into typed functions, imported as `import { m } from
'#lib/paraglide/messages.js'` and called in templates: `{m.error_not_found()}`.

- `messages/en.json` (the base language and the fallback) and
  `messages/fr.json` hold the strings; `project.inlang/settings.json` lists
  the locales. `src/lib/paraglide/` is generated (by `npm run messages`, which
  `prepare`, `check` and the Vite plugin run) and git-ignored. The
  message-format plugin is a pinned devDependency loaded from `node_modules`
  (`modules` in `settings.json`), so compiling needs no network.
- Key names: `<screen>_<thing>` (`pair_title`), `error_<code>` for the server
  error codes (`error_generic` for any other failure) and `job_kind_<kind>`
  for job kinds. A `{name}` parameter is passed as `m.key({ name })`; plurals
  and other variants use the message-format variant syntax. A test checks that
  both files have the same keys and the same parameters.
- `src/lib/i18n/locale.svelte.ts` holds the language: `locale.current` is a
  `$state` read from Paraglide's own resolution (`localStorage`, then the
  browser language, then English) and `locale.set(language)` stores the choice,
  sets `<html lang>` and re-renders every message in place. Paraglide's
  `getLocale` is overridden to read that state, so a language change does not
  reload or remount the page (the settings page keeps its event stream).
- Formatting: never build a number, date or relative time by hand. Use
  `src/lib/i18n/format.ts` (`formatNumber`, `formatDate`, `formatDateTime`,
  `formatRelative`, all `Intl`-based) and pass `locale.current`, so the screen
  re-renders when the language changes. A count shown in a sentence is
  formatted first and passed next to the number: the plural message selects on
  `count` (`local countPlural = count: plural`) and displays `countText`. Job
  kinds go through `jobKindLabel` (`src/lib/i18n/job-kind.ts`): add a
  `job_kind_<kind>` message and register it in `JOB_KIND_LABELS`; an unknown
  kind is shown as is.
- Language sync (`src/lib/i18n/sync.ts`, wired in `app.ts`): the server holds
  the language (`/api/v1/settings/language`) and is the truth; `localStorage`
  is only a cache that makes the first paint right, and it is kept on
  sign-out. The first device to connect, when the server has no language yet,
  stores the language it shows (Paraglide's resolution: `localStorage`, then the
  browser language, then English). The settings page syncs on every stream connect
  (reconnects and `resync` included) and on `settings_changed`; a failed
  request keeps the cached language. `LanguageSection.svelte` stores the
  choice on the server first and applies it only when that succeeded.
- Language names are written in their own language and are not translated
  (`LANGUAGE_NAMES` in `locale.svelte.ts`; the choice lists Paraglide's
  `locales`); `Unified Mailbox` is not translated either. The server status
  code is translated through `healthLabel` (`src/lib/i18n/health.ts`).

To add a message: add the key to `messages/en.json` and `messages/fr.json`
(the same parameters in both), then call `m.<key>()`.

To add a language, in the same change:

1. add `messages/<code>.json` with every key of `messages/en.json`;
2. add the code to `locales` in `project.inlang/settings.json`;
3. add its name, in itself, to `LANGUAGE_NAMES` in
   `src/lib/i18n/locale.svelte.ts` (`npm run check` fails until it has one,
   once the contract lists the code);
4. add the variant to `Language` and `LanguageDto` in the server, then
   regenerate the contract (`mise run openapi`) and the client types
   (`npm run generate`).

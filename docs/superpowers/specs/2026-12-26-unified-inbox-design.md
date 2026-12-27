# Unified inbox

Issue: #35. Decides #118. Style: [UI style](2026-12-24-ui-style-design.md),
section "Inbox, search and filters", which this document completes.

## Intent

One list of the mails of every account, to check whether something
important arrived. What the list holds is always explained by the chips on
screen. The server exposes no mail yet, so this brings the first mail routes,
the first action the user asks for, and the event that keeps the list fresh.

Not here: opening a mail, the resizable pane and marking as read after 1.5 s
(#36), search (#38), conversations and the reply states (#39), the other
actions (#40, #41), snoozed and muted (#42). The panel shows no filter whose
feature does not exist.

Failures to avoid: a list that moves under the reader's eyes, a mail skipped
or shown twice between pages, a read state that flips back by itself.

## Approaches

- **Four pull requests** (chosen by the owner): the phone navigation (#208),
  reading (server), read or unread (server), the screen. One would be too
  large to review; two would mix harmless reads with writes to mailboxes.
- **One `mails_changed` event without content** (chosen by the owner)
  rather than one event per mail. The client cannot tell whether a changed
  mail belongs to the filtered list, so it would reload anyway.
- **Pages by position** (`received_at`, then id; chosen) rather than by
  offset, as in Mailbot, where a new mail shifts the pages.

## Reading

### `GET /api/v1/mails`

| Parameter | Meaning |
| --- | --- |
| `location` (repeatable) | `inbox`, `archive`, `junk`, `sent`, `trash` |
| `folder` (repeatable) | `<account id>:<path>`, its subfolders included |
| `account_id` (repeatable) | Those accounts |
| `tag` (repeatable) | Tag keys |
| `untagged` | When true, the mails without a tag, or with an unknown one |
| `unread`, `locked`, `gone` | When true, only those mails |
| `hide_spam` | When true, leaves out the spam tag and what is flagged as phishing |
| `since`, `until` | `since` <= received < `until`, RFC 3339 |
| `before` | The `next_before` of the previous page, opaque |
| `limit` | 1 to 200, 50 when absent |

- `location` and `folder` widen together. Without either: everything except
  trash, sent and junk. Tags widen among themselves, `untagged` included, and
  accounts too. Everything else narrows.
- `hide_spam` hides exactly what it says; the client decides when to send it.
- Newest first, then the highest id.
- An unread state the server does not know counts as read.
- An account being removed is absent. An unknown tag, account or folder
  matches nothing. A malformed or empty value is `invalid_request`, unlike
  Mailbot, which ignored it.
- Path comparison ignores case for every alphabet, not only ASCII as in
  Mailbot. `Clients` does not match `Clients2`.

Answer: `{items, total, next_before}`. An item: `id`, `account_id`,
`received_at`, `sender`, `sender_name`, `recipients`, `subject`, `location`,
`folder_path`, `sent`, `tag` (null without one), `sorted`, `is_phishing`,
`is_read`, `locked`, `gone`, `summary`, `preview` (the first 200 characters of
the text). Mail text goes out as plain text: the client never renders it as
HTML.

### `GET /api/v1/folders`

`{folders: [{account_id, path}]}`: the user folders that hold at least one
indexed mail, gone mails left out. The client builds the tree. No count: it
would ignore the filters, and would contradict the number of mails listed.

Both are query services that read SQLite directly, behind a port of their
own. The table's rows hold the bodies, so one index carries the list's order
and every column it filters on: a mail left out is never read, whatever the
filters.

## The event

`Event::MailsChanged`, `mails_changed` on SSE: "reload the lists of mails".

- Published after the write, only when a row changed: a mail stored,
  classified, moved, locked, reconciled, gone, pruned or marked read.
- Sent from one place, a wrapper around the mail repository, rather than from
  each of the twenty writes: none can be forgotten.
- At most once a second, the last change always announced, so that a long pass
  never overflows the bus (256 events).
- Deleting a tag or an account already has its own event; the list also
  reloads on `tags_changed` and `accounts_changed`.

This settles #118: a reconciliation that changed nothing publishes nothing.

## Read or unread

- `PUT /api/v1/mails/{id}/read` with `{read}`: one mail, answered once the
  mailbox has taken it (204). Unknown mail: `not_found`. Mailbox out of
  reach, to reconnect, or that refuses: `provider_unavailable`, and nothing
  changes in the index.
- `POST /api/v1/mails/read` with `{ids, read}`, 1 to 1,000 ids: a job
  (`mails_read`), answered 202 with its id. A failure counts in `failed` and
  the others go on. An id that no longer exists counts as failed; Mailbot
  dropped it without a word.
- The mailbox is written first, then the index. A mail already in the wanted
  state in the index is still sent: the index may be late.
- The time of the change is kept (`read_set_at`), so that a listing taken
  before it does not undo it. Not `touched_at`: the label check would take the
  mail for a labelled one. No account lock: a pass can hold it for minutes.
- In a job, once a mailbox must be reconnected, asks to wait, or was out of
  reach three times in a row, its remaining mails fail without a call. Each
  mail is read again right before its write. The last choice asked for wins,
  whichever job writes last (`read_asked_at`): Undo works while a job runs. A
  mail moved under another id is found by its key.
- A provider that asked the sync to wait is still called: the user is waiting.
- New origin `ActionOrigin::MarkRead`, which applies in dry-run: the user
  asked for it. Audited with the device, one entry per mail changed.

## The screen

`/inbox`, in the navigation; `/` opens it.

### List

- A row as drawn in the mockup: sender and time, subject and tag, summary on
  two lines at most. A lock when locked, "Missing" when gone. A sent mail
  shows "To: …" and never "Not sorted". No subject: "(no subject)".
- The time: `14:32` today, the weekday and day within a week, the day and
  month within the year, then the year too.
- Compact mode hides the summary.
- Until #36 a row does not open, and does not look clickable. The list has
  the screen to itself, at a readable width on a computer.
- On a computer, a row shows its read or unread button on hover and focus,
  without moving anything. On a phone, it goes through the selection.
- "Show more" loads the next 50.

### Chips and URL

- `/inbox` alone means the two starting chips. The URL holds only what
  differs, so that a link stays short; Back undoes a change of filter.
- Removing Inbox gives "Everywhere", a chip without a cross: Inbox is chosen
  again in the panel.
- "Spam hidden" leaves while junk or the spam tag is asked for, and comes back
  after, unless it was removed.
- A relative date (today, 7 days, 30 days) stays relative in the URL. A chosen
  period includes its last day. Days are those of the device.
- An invalid value in the URL is ignored and shows no chip.

### Filters panel

State (unread, locked, missing), tag, account, date, folder: Inbox, Archive,
Junk, Sent, Trash, then the tree of each account that has folders. Ticking a
folder includes its subfolders. A choice applies at once; the button at the
bottom says how many mails match and closes the panel. "Clear all" returns to
the two starting chips.

### Selection and shortcuts

- A button shows the checkboxes; the top of the list becomes the action bar,
  with the number selected and read or unread. "Select all" takes the loaded
  rows. Mails become read if one of them is unread, otherwise unread.
- The change shows at once. A failure puts the row back and says so. A
  selection offers Undo for 8 seconds; a single row does not, its button being
  the way back.
- `j` and `k` (or the arrows), `x`, `u`, `Escape`, `?` for the list of
  shortcuts. They work while the focus is in the list only (WCAG 2.1.4), which
  takes it on arrival on a computer.

### Staying fresh

- The event stream moves from Settings to the layout: one connection for the
  app, whatever the screen.
- `mails_changed`, grouped over 800 ms: the list reloads by itself at the top,
  with nothing selected and one page loaded. Otherwise a "List changed,
  refresh" button appears. A reconnection counts as a change.
- An answer that arrives after a newer request is dropped.

### States

Loading, no account connected (with the way to Settings), nothing found (with
"Clear filters"), and a failure, which keeps the rows already shown and offers
to try again. The number of mails is announced.

## Phone navigation (#208)

Under 600 px the bar comes after the page in the document, as it is drawn. A
"skip to content" link would leave the order wrong for a screen reader. The
missing test of `Tooltip` comes along.

## Tests

- Server: every filter alone and combined, equal dates across pages, a mail
  arriving between two pages, accents and case in folders, an account being
  removed; each place that publishes the event, and that it stays silent
  without a change; the failure of a mailbox, and a listing older than the
  action.
- Client: the URL both ways, each rule of the chips, the refresh rules, late
  answers, a read state put back, both widths, no style violation (CSP).
- Not covered here: Safari, real phones and screen readers (#207).

# Sync controls in Settings

Issues: #259 (pause), #130 (full resync), #172 (history import). Style:
[UI style](2026-12-24-ui-style-design.md). Approved by the owner. The server
routes exist; nothing changes on the server.

## Intent

The user pauses, resumes and repairs the sync from the app, and sees when it
waits for them. Until now only a raw API call could end a pause.

Not here: a "Read now" button, changes to the server.

Failures to avoid: a pause met without a way to end it; a confirmation given
for numbers the user did not see; a progress that looks stuck; a removal that
reads as a deletion in the mailbox.

## Approaches

- **A section "Sync" in Settings, right after Accounts** (chosen by the owner).
  It replaces the place first planned, System status, which only tells facts.
- **In System status.** The controls would be at the bottom, among the facts.
- **Raw counters, one per line.** Nineteen lines nobody reads: they are grouped
  instead.

## Section "Sync" (#259, #130)

Its address is `/settings#sync`.

### Pause

- "Automatic reading", with the hour of the next one, "Reading…" while a cycle
  runs, or "Paused".
- "Pause" and "Resume" act at once, without a confirmation. The state follows
  `sync_changed`: another device may have changed it.
- While paused, the text says that it holds for every device, and that new
  mails and one-time codes no longer come in.

### Full resync

- "Resync…" opens a dialog: every mailbox is read again, and Claude sorts the
  mails that have no tag. A checkbox, off, adds `sync_labels`: the app's tags
  are put back in the mailboxes, in simulation too.
- Progress: accounts done out of the total, from the `job` events, and
  `GET /api/v1/jobs/{id}` after a cut.
- While paused, the server runs a single round of a requested resync, and what
  is left waits for the resume. The section says so while such a job runs.
- The last result stays on the device, under the button, until the next one. A
  server that no longer knows the job shows nothing.
- An `interrupted` job: the server restarted. It goes on with the resync, which
  is no longer followed; the section says so, with the time of the restart, and
  that a pause holds what is left.

The counters, without the zeros, or "Everything was up to date." when all are:

| Group | Counters |
|---|---|
| Mails | `new`, `moved`, `read`, `gone`, `back` |
| Sorting | `classified`, `adopted` |
| Tags | `labeled`, `relabeled`, `simulated` |
| Forgotten | `pruned`, `prune_waiting` |
| Warnings | failed accounts, `inventory_cut` and `inventory_failed`, `unclassified`, `label_failed`, `label_listing_cut`, `label_abandoned` |

`inventory_cut` and `inventory_failed` count passes, not accounts: the warning
gives no number. `prune_suspended` is not repeated, since the warning below says
it, but then not everything was up to date.
A counter that the client does not know is ignored.

### Mails gone from a mailbox

From `AccountDto.prune`, per account:

- `done`: nothing; the result above says it.
- `skipped`: a quiet line. The mailbox was read in part, so no missing mail was
  forgotten. It is not an error: the next resync tries again.
- `suspended`: a warning with `missing` out of `kept`, and that none is
  forgotten until the user confirms.
- `suspended`, with `accepted` at least `missing`: "Confirmed", and what comes
  next. The resync that follows forgets nothing yet: it marks the mails as gone,
  and one that runs at least 12 hours later forgets them.

`confirm_prune` accepts every suspended account at once, at the number the
server knows then. So one button serves them all; its dialog loads the accounts
again when it opens, and lists each with its numbers. It says that confirming
starts a full resync, that a later one forgets the mails, 12 hours after or
more, and that nothing is deleted from the mailboxes.

The server sends no event when `prune` changes: Settings loads the accounts
again when a resync job ends, and Home follows the events of these jobs.

### On Home

The pause and a suspended removal, not yet confirmed, become warnings of their
own line, each a link to the section: only the user can settle them.

## History import, on the row of each account (#172)

A checkbox "Import the history" (`PUT /api/v1/accounts/{id}/history`). It says
once, under the list, that Claude does not sort these mails, that they keep the
tags they have, and that the pause does not stop the import. Below the checkbox,
while a pass runs, its progress from the `history_index` job; otherwise the
mails imported, the last error and the next pass. The server imports one account
at a time: a due import says that it waits for another one.

| Code | Text |
|---|---|
| `reconnect` | Reconnect this account to go on with the import. Once it is connected again: The mailbox refused access to the last import. |
| `unavailable` | The mailbox stopped answering. |
| `listing_failed` | The list of mails could not be read. |
| `too_many_failures` | Too many mails could not be read: the import stopped. |
| `mails_failed` | Some mails could not be imported. |
| `listing_cut` | The mailbox is too large: only a part is imported. |
| any other | The last import did not finish. |

## Delivery

Two pull requests: the section and Home, then the history.

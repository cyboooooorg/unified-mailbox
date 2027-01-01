# Unified Mailbox

Sorts Gmail, Outlook and Proton Mail mailboxes with Claude: category,
priority, spam and phishing detection, rules, one-line summaries. A rewrite
of Mailbot as a headless Rust server with an API, and clients that only talk
to that API: a web app, and iOS and Android apps built from the same code.

Each provider is an adapter behind the same `MailProvider` port, so other
providers can be added later without touching the sorting logic: any IMAP
mailbox (Fastmail, iCloud, a self-hosted server…) or another provider's API.
Proton Mail has no public API: it is reached through
[Proton Mail Bridge](https://proton.me/mail/bridge), which exposes the
mailbox over IMAP on the server.

Status: foundations in progress, nothing usable yet. The target
architecture and the working rules are in [CLAUDE.md](CLAUDE.md).

## Prerequisites

- [mise](https://mise.jdx.dev), which installs the pinned tools
  (`mise.toml`).
- [Tailscale](https://tailscale.com) on the server and on every client
  device: the server is reachable only on the tailnet.
- For a Proton Mail account: Proton Mail Bridge running on the server,
  which requires a paid Proton plan.

## Installation

```bash
git clone git@github.com:cyboooooorg/unified-mailbox.git
cd unified-mailbox
mise install
```

## Usage and configuration

Run the server from `server/`:

```bash
cargo run -p app
```

The server serves the API on `LISTEN_ADDR` until it receives SIGTERM or
Ctrl-C, then stops cleanly. Every route is under `/api/v1`; the contract
is `api/openapi.json`. See [Pairing a device](#pairing-a-device) to get
a token.

With `CLIENT_DIR` set, the same server also serves the web client: a file
of the directory, `index.html` for an app page such as `/jobs/42`, a plain
404 for a missing asset. An unknown `/api` path stays the JSON 404. See
[Web client](#web-client).

### Web client

Build the client once, point `CLIENT_DIR` at the result and start the
server:

```bash
(cd client && npm ci && npm run build)
cd server
CLIENT_DIR=../client/build cargo run -p app
```

Open the server address (`http://127.0.0.1:8000` by default; over
Tailscale, the address `tailscale serve` gives). An unpaired browser
shows the pairing page: print a code with `cargo run -p app -- pair-code`,
enter it and keep the suggested device name or change it. Settings then
opens: the appearance (light, dark or same as the device, three palettes,
two densities, kept on each device), the language, the accounts (see
[Accounts](#accounts)), the sorting (simulation or active, see
[Mode](#mode)), the tags Claude sorts with (see [Tags](#tags)), the
paired devices, and the system status, which follows the event stream.
The devices section lists who reaches the server and when each was last
seen, revokes one, and shows a code to pair another (see [Pairing a
device](#pairing-a-device)). While the server only simulates, a badge
says so on every screen. A revoked browser goes back to the pairing
page.

### Configuration

The server reads its configuration once, at startup, from environment
variables. A `.env` file in the working directory is read too, if there
is one, and a variable set in the real environment wins over the same
one in `.env`. Copy `.env.example` into the directory you run the server
from (`server/.env` with the command above) to start.

- Names are exact and upper case: `dry_run` is not `DRY_RUN`, and is
  ignored.
- An unset variable, or one set to an empty value, takes its default.
  Values are trimmed.
- The server checks every variable at startup. If any is invalid, it
  prints all of them, one per line, and exits with status 1.
- Booleans accept `true`/`false`, `t`/`f`, `1`/`0`, `yes`/`no`, `y`/`n`
  and `on`/`off`, in any case.
- In `.env`, `$NAME` and `${NAME}` are replaced by the variable's value,
  unquoted or in double quotes. Put a value holding a `$` in single
  quotes to keep it as written.
- A malformed `.env` stops the server with the line number only, never
  the line's content. An unreadable `.env` (a directory, no permission,
  not UTF-8) stops it too, without its content.
- A variable the server reads whose value is not valid UTF-8 is
  reported like any invalid variable, without its value. Other
  variables that are not valid UTF-8 are ignored.

| Variable | Default | Meaning |
| --- | --- | --- |
| `DATA_DIR` | `./data` | Directory of the database (`unified-mailbox.db`) and, by default, of the key file. Created with mode `0700` when missing. |
| `KEY_FILE` | `$DATA_DIR/secret.key` | The secret key file (see below). Its directory must exist. |
| `DRY_RUN` | `true` | Mode until one is set in the app or through the API: change nothing in the mailboxes, except actions the user asked for. Once a mode is stored, it wins. |
| `SPAM_THRESHOLD` | `90` | Spam or phishing confidence, from 0 to 100, at or above which a mail goes to the junk folder. |
| `PROTECT_KNOWN_SENDERS` | `true` | Never send to junk a mail from a sender the user knows and that passed DMARC. |
| `ARCHIVE_CATEGORIES` | empty | Comma-separated tag keys (such as `newsletter,promotion`) whose mails are archived once classified. `unknown` is reserved (mails the classifier refused) and rejected. Each key must be an existing tag, or the server refuses to start; to archive a user tag, create it through the API, then add its key here and restart. A listed tag cannot be deleted (`409` `tag_in_use`). |
| `TRUSTED_SENDERS` | empty | Comma-separated addresses (`name@example.com`) or domains (`example.com`, subdomains included) whose mail is trusted, provided it passed DMARC. A public webmail domain such as `gmail.com` is refused (trust an address on it instead). Read-only through the API, where they show up as `config`. See [Trusted senders](#trusted-senders). |
| `LISTEN_ADDR` | `127.0.0.1:8000` | Socket address (`host:port`, IPv6 as `[::1]:8000`) the API listens on. With port `0`, the system chooses a free port, and the `listening` log line gives it. Behind Tailscale, keep the loopback address and expose it with `tailscale serve`, or use the tailnet address. In Docker, use `0.0.0.0:8000` and publish the port on the tailnet interface only. |
| `CLIENT_DIR` | empty | Directory of the built web client, served on every path outside `/api`. It must hold an `index.html`, or the server refuses to start. Unset: the API only. See [Web client](#web-client). |
| `AUDIT_RETENTION_DAYS` | `30` | Days the audit log keeps an entry (1 to 3650). See [Audit log](#audit-log). |
| `POLL_INTERVAL` | `60` | Seconds between two sync cycles (15 to 3600). |
| `BACKFILL_DAYS` | `3` | Days of inbox mail the classifier is asked about (0 to 90, 0 = none). |
| `JUNK_DAYS` | `30` | Days of junk mail the sync loop reads (1 to 90). |
| `INDEX_DAYS` | `90` | Days of inbox mail indexed without classification (1 to 3650). The inbox and the Sent folder are read over the larger of `INDEX_DAYS` and `BACKFILL_DAYS`. |
| `INDEX_PER_CYCLE` | `200` | Mails indexed per sync cycle at most, per folder: inbox, junk and Sent (1 to 5000). |
| `RESYNC_INTERVAL_HOURS` | `24` | Hours between two full resyncs of an account (0 to 168, 0 = only on request). See [Sync](#sync). |
| `LABEL_STALL_HOURS` | `6` | Hours a requested resync waits for an unavailable classifier before ending its label check without it (1 to 168). See [Sync](#sync). |
| `LABEL_RETRY_DAYS` | `30` | Days a requested resync leaves a mail whose classification Claude rejected or failed before asking again (1 to 365). See [Sync](#sync). |
| `REPLY_DAYS` | `30` | Days a mail that expects an answer stays "to reply" (1 to 365). |
| `FOLLOWUP_DAYS` | `3` | Days before a mail sent without an answer is "waiting for a reply" (1 to 30). It stops after 60 days. |
| `CLAUDE_BUDGET` | `0` | Whole US dollars per UTC month the classifier may spend through the API (0 to 1000, 0 = unlimited). Counted from the price table of the adapter; calls made on a Claude subscription (`claude-code`) are not counted. |
| `CLASSIFIER_BACKEND` | `anthropic-api` | Which classifier runs: `anthropic-api` (Claude through the Messages API) or `claude-code` (the Claude Code CLI, on a subscription; see [Classify on a Claude subscription](#classify-on-a-claude-subscription)). |
| `CLAUDE_MODEL` | `claude-haiku-5-5` | Model that classifies: `claude-haiku-5-5`, `claude-sonnet-5-5` or `claude-opus-5-5`. |
| `CLAUDE_EFFORT` | `low` | Reasoning effort: `low`, `medium` or `high`. |
| `MAX_BODY_CHARS` | `2000` | Characters of a mail body sent to the classifier (200 to 20000). |
| `ANTHROPIC_API_KEY` | unset | Anthropic API key. Visible ASCII only (else the server refuses to start). A secret, never logged. Unset: the server runs but classifies nothing. |
| `CLAUDE_CODE_OAUTH_TOKEN` | unset | Long-lived token of the Claude subscription, for `claude-code`. Visible ASCII only (else the server refuses to start). A secret, never logged. Unset with `claude-code`: the server runs but classifies nothing. |
| `CLAUDE_CODE_PATH` | `claude` | The Claude Code CLI program. A bare name is looked up in `PATH`; a relative path with a `/` is taken from the server's working directory. |
| `GOOGLE_CLIENT_ID` | unset | OAuth client ID of your Google Cloud project. Unset or blank: Gmail is disabled and `GOOGLE_CLIENT_SECRET` is ignored. See [Connect Gmail](#connect-gmail). |
| `GOOGLE_CLIENT_SECRET` | unset | OAuth client secret. Required when `GOOGLE_CLIENT_ID` is set. Visible ASCII only (else the server refuses to start). A secret, never logged or quoted in an error. |
| `MS_CLIENT_ID` | unset | Application (client) ID of your Microsoft Entra app registration. Unset or blank: Outlook is disabled and `MS_CLIENT_SECRET` is ignored. See [Connect Outlook](#connect-outlook). |
| `MS_CLIENT_SECRET` | unset | Client secret value of that registration. Required when `MS_CLIENT_ID` is set. Visible ASCII only (else the server refuses to start). A secret, never logged or quoted in an error. |
| `BASE_URL` | unset | Public URL of the server, such as `https://box.example-tailnet.ts.net`. Required when `GOOGLE_CLIENT_ID` or `MS_CLIENT_ID` is set, and checked whenever set: `https://`, or `http://` on `localhost` or `127.0.0.1`; no path, query or fragment. Google redirects to `BASE_URL/oauth/google/callback`, Microsoft to `BASE_URL/oauth/microsoft/callback`. |
| `RUST_LOG` | `info` | Log filter, in [`tracing-subscriber` `EnvFilter`](https://docs.rs/tracing-subscriber/latest/tracing_subscriber/filter/struct.EnvFilter.html) syntax, such as `info,sqlite=debug`. Logs go to stderr. The records of the IMAP library and of the HTML parser are never written, whatever the filter: they hold passwords and mails. |

Each later feature adds its variables to this table and to
`.env.example`.

### Pairing a device

Every route needs an `Authorization: Bearer <token>` header, except
`GET /api/v1/health`, `POST /api/v1/pairing`, the two under
`/api/v1/mail-views` and `GET /api/v1/attachments/download`, whose address
holds a short-lived token of its own. A bearer token belongs to one device and
is revocable on its own.

For the first device, print a one-time code on the server (from
`server/`, or `unified-mailbox pair-code` in the container):

```bash
cargo run -p app -- pair-code
```

It prints a code such as `04HM-ASW9`, valid for 10 minutes and usable
once. Exchange it for a token, giving the device a name:

```bash
curl -X POST http://127.0.0.1:8000/api/v1/pairing \
  -H 'Content-Type: application/json' \
  -d '{"code": "04HM-ASW9", "name": "My phone"}'
```

The response holds the token (`um_...`). It is shown once and stored only
as a hash: keep it. Send it as `Authorization: Bearer <token>`.

- A paired device creates the code of the next one with `POST
  /api/v1/devices/pairing-codes`. In the web client: Settings, Devices,
  "Pair a device", then open the same address on the other device and type
  the code.
- `GET /api/v1/devices` lists the devices, and `DELETE
  /api/v1/devices/{id}` revokes one: its token stops working at once, and
  so do the codes it made that were not used yet. In the web client:
  "Revoke" in Settings, Devices.
- When every device is lost or revoked, run `pair-code` again on the
  server.

### Jobs and events

Long operations run as jobs. Every route is under `/api/v1` and needs the
bearer token.

- `GET /jobs` lists the running jobs, oldest first.
- `GET /jobs/{id}` returns one job (`404` when unknown): its `status`,
  `done`, `failed` and `total` counters, its `counters` (a map of named
  counts, empty for most jobs; the resync job fills it), its `error` and
  its dates. The `job` event carries the same fields.
- `GET /events` is a server-sent event stream.

The stream starts with `retry: 3000`. Each event is one `data:` line
holding JSON tagged by `type`: `job` (a job changed), `device_paired` and
`device_revoked` (reload the device list), `settings_changed` (reload the
settings), `tags_changed` (reload the tags), `sync_changed` (reload
`GET /api/v1/sync`), `accounts_changed` (reload the accounts),
`mails_changed` (reload the lists of mails, at most once a second),
`codes_changed` (reload `GET /api/v1/codes`),
`trusted_senders_changed` (reload the trusted senders), `classifier_budget`
(the monthly classifier budget crossed a threshold, `level` is `warning` or
`reached`: reload `GET /api/v1/classifier/status`) or `resync` (events were
missed). A `: ping` comment goes out every 15 seconds. The stream ends after a
`resync` (the
client reconnects), when its own device is revoked, and when the server
stops.

The client reads the stream with `fetch` and the bearer token, never
`EventSource` and never a token in a URL. On every connect, every
reconnect and every `resync`, it reloads what it shows (and calls
`GET /jobs/{id}` for a job it follows): events only tell what changed
since.

A `history_index` job follows a pass of the history import (see History
under Sync): one job per pass and account, `total` is the number of
listed mails not stored yet, `done` the mails handled, `failed` the
mails that could not be fetched, and `counters` holds `indexed`
(stored), `skipped` (left out: sent, junk or trash mail, a mail the
account sent itself, an inbox mail inside the sync window, which the sync
pass owns, or a mail gone from the mailbox since the listing) and `known`
(listed but already stored: mostly stored before the pass, plus the mails
the sync pass stored since the listing).

A job does not survive a restart. At startup, the jobs that were running
become `interrupted` with their `finished_at` set. Finished jobs are
kept for 30 days, then deleted.

When the database refuses the end of a job (disk full, for example),
the server keeps that end in memory: the API already reports it, and
the server writes it again every 30 seconds and once more when it
stops. Only if the process dies before that write succeeds is the job
found `interrupted` at the next startup.

### Classifier budget and pause

`CLAUDE_BUDGET` caps what the classifier may spend through the API in a
UTC month (whole US dollars, `0` = unlimited). The spend counts every
API cost the adapter reports, refusals and rejected mails included,
from the adapter's price table. The Claude subscription never counts.
The month turns at 00:00 UTC.

- At 80 % of the budget the server publishes one `classifier_budget`
  event with `level` `warning`, and at 100 % one with `reached`. Each goes
  out once per month, restarts included.
- Over budget, the classifier is not called; such mails are
  stored without AI (`over_budget`). Raising `CLAUDE_BUDGET`
  lifts the limit at the next start; the 80 % and 100 % events already
  sent this month are not sent again.
- After a transient failure of the service, the classifier is paused:
  1 minute, then 2, 4, 8, 16 and at most 30 minutes while it keeps
  failing, or the service's own `retry-after` when it is later. A
  success ends the pause. A restart clears it.
- `GET /api/v1/classifier/status` returns `month`, `spent_nanodollars`
  (1 nanodollar is 1e-9 USD), `budget_nanodollars` (`null` when
  unlimited), `warned`, `reached` and `paused_until` (`null` unless
  paused), and what is configured: `engine` (`api` or `claude_code`) and
  `model`. It needs the bearer token.
- `usage`, in the same answer, is how much of the Claude subscription is
  used, over 5 hours and 7 days: `{"observed_at": "…", "windows":
  [{"window": "five_hour", "utilization": 0.13, "resets_at": "…"}]}`. The
  CLI tells it with each mail sorted and the server keeps it in memory: it
  is `null` with the API, after a start until a mail is sorted, and once
  every period told has ended.

### How a mail is sorted

- A mail that already carries a live tag in the mailbox keeps it
  (adopted, whatever its age): Claude is not asked.
- Otherwise Claude classifies recent mails; older ones are stored
  without a category.
- The code decides the move from the classification, never the model:
  junk at or above `SPAM_THRESHOLD`, archive for `ARCHIVE_CATEGORIES`,
  and, while `PROTECT_KNOWN_SENDERS` is on, senders the mailbox already
  knows (and whose mail passed DMARC) are spared junk. A sender is known
  when the user wrote to it, when one of its mails was rescued or
  [corrected away from spam](#mails-and-folders), or when it has enough
  legitimate mail.
- The decision is stored first, then applied (tag, then move), and the
  audit log records the classification and the move.
- In dry-run mode the decision is stored as `simulated` and the mailbox
  is not touched. `DRY_RUN=true` (the default) gives the mode until one
  is stored; see [Mode](#mode) to switch it at runtime.

- A mail that arrives in the inbox in a
  [muted conversation](#mails-and-folders) is archived instead, unread and
  without a call to Claude, in dry-run mode too. One already locked in the
  mailbox is sorted as usual. In the junk, a mail of a muted conversation is
  sorted as usual too, but Claude's decision to take it out sends it to the
  archive.

### Sync

The server polls every connected account on its own, every
`POLL_INTERVAL` seconds, from startup (the first cycle runs at once).
Accounts sync side by side, at most 8 mails at once across them, and one
account's failure never stops the others. A new account is synced at
once, without waiting for the next cycle. The sync cycle runs only the
incremental pass described below; the full resync runs in a loop of its
own, so it never delays the sync of the other accounts nor a manual
sync.

- A label or a move that fails for now (the provider is unavailable,
  too busy or unreachable) is tried again by later passes: after 5
  minutes, 30 minutes, 2 hours, 6 hours, then 24 hours, or later when the
  provider asks for it. After the sixth failure the mail stays where it
  is (`action_gave_up` in the logs). An action stopped by refused
  credentials waits for the reconnection. Each retry reads the mail
  first: a move already done is not done again, and a mail you moved,
  locked or relabelled meanwhile, or whose tag you deleted without
  refiling its mails, stays where you left it. So does a mail of a muted
  conversation that you unmuted before it could be archived. Correcting a mail
  by hand drops the move Claude had planned for it. An error that is not
  transient is not retried.
- Each pass finishes the actions a crash or such a failure left pending,
  once they are due, then reads the
  inbox and the junk folder and stores the mails it does not know yet,
  newest first, `INDEX_PER_CYCLE` per folder at most. The inbox is read
  over the larger of `INDEX_DAYS` and `BACKFILL_DAYS`, the junk folder
  over `JUNK_DAYS`. Once a folder is fully read, later passes list only
  its last 2 days. While mails remain over the cap, the next cycle
  starts after 2 seconds instead of `POLL_INTERVAL`.
- The Sent folder is read last, once the pass has stored the inbox and
  junk mail, the reconciliation and the lock mirror are done (and, in a
  full pass, the inventory), over the same window as the inbox and with
  the same cap. Its mails are stored read, without classification and
  without any action, so that the known-sender check and the full-text
  search see what the user wrote; they are not counted among the pass's new
  mails, never reconciled with the mailbox's listing (the full resync's
  inventory still follows them) and never classified, even by a
  requested resync. A mail listed there that turns out to be in the
  inbox (sent to oneself) is left to the inbox pass. A Sent listing
  that fails other than by an unavailable provider or a reconnection
  (`sync_sent_listing_failed` in the logs) is skipped for the pass,
  which goes on; an unavailable provider or a reconnection ends the
  pass as for the other folders.
- Between reading and storing, every pass reconciles the database with
  the mailbox over what it just listed (the last 2 days once a folder
  is fully read): the mailbox wins. A stored mail read, unread or moved
  between the inbox and the junk folder in the webmail (or any other
  mail client) takes that state; one moved back from junk to the inbox
  is marked `rescued`. A read state the mailbox could not tell (a cut
  Gmail unread listing) is kept as stored. A mail that left both
  folders, when neither listing was cut, is looked up in the mailbox: it
  takes its real place (archive, a folder, trash), or is marked gone
  when the mailbox no
  longer has it (deleted for good; it is not looked up again, and comes
  back if it is listed again). A move is logged in the audit log by the
  `mailbox` actor (`moved`, `rescued`); a read state is not. A change
  the server made itself since the pass started (a Claude action) is
  never overwritten. Reconciliation writes nothing to the mailbox, so it
  runs the same in dry-run mode. A Gmail lookup costs 5 quota units, at
  most 100 lookups per pass and account; the others wait for the next
  pass.
- Claude is asked only about mails of the last `BACKFILL_DAYS` (inbox)
  or `JUNK_DAYS` (junk); older ones are stored without a category.
  `BACKFILL_DAYS=0` never asks.
- A mail the classifier could not answer for (paused, over its
  limit) is not stored: it is read again, however old it gets, until it
  is. While the classifier is paused, nothing new is read, except in
  the inbox when `BACKFILL_DAYS=0` (no inbox mail is asked about).
- A mail that could not be downloaded is read again while the listings
  hold it, two days for a mailbox already indexed; then by the next full
  resync.
- A provider that is unavailable, or asks to wait, is left alone until
  its time; an account whose credentials no longer work is marked
  `needs_reconnect`, unless it was reconnected during the pass: the new
  credentials are kept. The pass is recorded in the account's `last_sync_at`
  and `last_error` (`provider_unavailable`, `mails_failed`,
  `locks_failed` or `classifier_paused`; see [Accounts](#accounts)).
- Every pass ends with the lock mirror, over the whole account. The
  mailbox's locks are compared with the server's, and the side that
  changed since the last agreement wins: a lock set or removed in the
  webmail is taken into the database and logged in the audit log by
  the `mailbox` actor (`locked`, `unlocked`); a lock changed on the
  server that the mailbox did not take yet is written to it, wherever the
  mail is and in dry-run mode too, since only you can have asked for it. A
  mail you locked, unlocked or moved from the app after the listing started
  is left to the next pass. An IMAP folder that takes no keyword cannot hold
  a lock: the server keeps it, and tries again at each pass in case the mail
  moves. A Gmail listing
  cut at the guard of 1,000,000 ids never unlocks anything: a mail missing
  from it is left as it is. A locked mail missing from a complete
  listing is looked up in the mailbox first: it is unlocked only when
  the mailbox still has it. A locked mail deleted for good is marked
  gone and keeps its lock, with no `unlocked` entry (at most 50 lookups
  per pass; the others wait for the next one). A listing or a write
  that fails shows as `locks_failed`. A locked mail the provider refuses for
  now ends the pass, and is tried again at the next one; from the fifth pass
  on it no longer holds back the locks after it.
- A full resync takes the mailbox back to what it really holds. The
  incremental pass above only sees the last 2 days of the inbox and the
  junk folder; the full resync covers every mail, whatever its age or
  place. It runs once per account every `RESYNC_INTERVAL_HOURS` (24 by
  default; `0` turns the schedule off) and on request
  (`POST /api/v1/sync/resync`, below). It runs in its own loop, apart
  from the sync cycle: the next resync round, at once for a request or
  a new account and every `POLL_INTERVAL` otherwise (2 seconds while a
  backlog remains), gives every due account its full pass, side by
  side. A full pass never delays the sync of the other accounts nor a
  manual sync. The account itself gets no incremental pass during its
  full pass's listing, indexing and inventory: a mail that arrives
  meanwhile waits for the account's next pass (usually one to two
  minutes late, once a day, for that account only). The label check
  comes after: the account's incremental passes go on during it, so a
  requested resync that classifies a large backlog of unclassified
  mails (up to `INDEX_PER_CYCLE` per pass, round after round) does not
  delay the account's new mail.
  It relists the whole index window (`INDEX_DAYS` and `BACKFILL_DAYS`,
  `JUNK_DAYS`) and reconciles and indexes it like a normal pass. Then it
  takes an inventory of the whole mailbox, every mail id with its place
  and read state, spam and trash included, and reconciles every stored
  mail with it: a mail archived, filed in a folder, moved from a folder
  to another, trashed, read or unread anywhere takes that state, and a
  mail the mailbox no longer has (deleted for good) is marked gone
  (`gone_since`; it comes back if the inventory lists it again). Moves
  are audited by the `mailbox` actor, as above. A cut or failed
  inventory concludes nothing it could not see: no mail is marked gone
  from a cut list of ids, no place changes from a cut label listing,
  and the job reports it. Gmail
  inventories the mailbox from label-filtered listings, without
  fetching a mail to reconcile it: about 2,000 quota units, one to two
  minutes, for 100,000 mails. The one exception is a stored mail dated
  before 2000-01-01 (a reception date Gmail once reported as the epoch)
  or more than a day ahead: the inventory fetches it again, one at a
  time, to repair its date, and stops repairing for the pass if the
  provider is unavailable or asks to reconnect. A
  repaired mail enters the recent windows, so the label check reaches
  it. The inventory writes nothing to the mailbox and runs the same in
  dry-run mode.
- The full resync ends the inventory with the prune, which removes gone
  mails from the index. A mail leaves the index only when it is no longer
  in the mailbox: the mailbox is never touched (a mail is never
  deleted from it, whatever the mode), only the server's row, its search
  entry and its place in lists and counts go, with one `pruned` entry in
  the audit log (actor `system`, task `prune`). It takes two complete
  inventories to get there:
  - the first that no longer lists the mail marks it gone (or the
    incremental pass did, see above), which starts a 12 hour delay;
  - a later complete inventory, at least 12 hours after, that still
    does not list it removes it. A mail listed again in between is not
    gone any more and starts over if it vanishes again.
  An inventory that failed, came back empty or did not reach every
  mail removes nothing (one whose locations or read states were cut
  still does: only presence counts), and neither does a row the
  server changed after the inventory started or one with an action
  pending. The default daily schedule therefore removes a mail about a
  day after the mailbox lost it.
  A breaker protects against a wrong inventory (a mailbox listing that
  comes back short): when more than 10 % of the
  account's mails outside trash and junk are missing, and at least 20
  of them are, the prune is suspended for that account. Nothing is
  marked gone and nothing is removed; moves and read states are still
  taken, and the sync goes on. It is checked again at every run and
  lets go by itself once the missing mails are listed again. If the mails
  really are gone (a large clean-up of the mailbox), confirm it with
  `POST /api/v1/sync/resync` and the body `{"confirm_prune": true}`: the
  confirmation accepts the missing mails the suspended run saw (the
  number is `accepted`), the resync marks them gone, and they are
  removed after the 12 hour delay at a later complete inventory. More
  missing mails than were accepted suspend it again.
  Each account keeps the state of its last prune run, shown as `prune`
  in `GET /accounts` (`null` before the first run): `status` is `done`,
  `suspended` (breaker) or `skipped` (the inventory failed, came back empty
  or did not reach every mail, so nothing was concluded; a pass the
  provider or a stop cut short writes no state); `at` is when it ended; `kept`
  counts the stored mails outside trash and junk, `missing` those of
  them the inventory did not list; `removed` the rows this run removed;
  `waiting` the gone rows still within the delay; `accepted` the
  confirmed number or `null`; `total` the rows removed over the
  account's life. The server sends no text: the client words it. No
  notification is sent when the breaker trips yet.
- The full resync ends with the label check, which brings the
  `Mailbot/<tag>` labels and the database back in line (the `Mailbot/*`
  labels are the [Tags](#tags)). It looks at every stored mail received
  in the index window, wherever it is now (inbox, junk, archive, a
  folder), except trash and gone mails, and it reads the labels the
  mailbox holds from one listing per tag. Then, for each mail:
  - a mail with no category, or `Unknown`, that carries a tag's label in
    the mailbox takes that tag as its category (logged by the `mailbox`
    actor as `classified` when the mail had a category; nothing to log
    when it had none). A label whose tag no longer exists counts as no
    label;
  - without the label sync, an unclassified mail carrying several live
    labels is left: not adopted, not classified, not counted (Mailbot
    adopted the one label it read);
  - a mail with a category but without its label, because the label was
    removed in the webmail, gets the label back. The database does not
    change, so nothing is logged;
  - a mail with neither a category nor a label is classified only when
    the resync was asked for (`POST /api/v1/sync/resync`), never in the
    daily one. The daily run would otherwise send every mail indexed
    without Claude (older than `BACKFILL_DAYS`) to the classifier,
    unasked. The mail is fetched to be classified. A refusal is stored
    as `Unknown`, so the mail is not billed again at the next check. A
    mail of a muted conversation is neither classified nor counted.
  Labels are written only where [Mode](#mode) allows: in dry-run mode a
  lost label is counted `simulated` instead of written, and a
  classification is stored but its label is not.
  A pass re-applies at most 5,000 labels per account (only successful writes
  count; dry-run simulates without limit), written in groups per tag (one
  Gmail `batchModify` per 1,000 mails), and classifies at most
  `INDEX_PER_CYCLE` mails. Gmail's `batchModify` ignores an id that no longer
  exists (a mail deleted for good between the listing and the write; a mail in
  the trash still exists), so such a mail counts as written for that pass and
  the next sync marks it gone. A failed write or fetch counts `label_failed` and
  uses up no cap. When a cap is reached with mails left, the check continues at
  the next resync round, after `POLL_INTERVAL`, with fresh listings; a resumed
  pass lists like an incremental one. A paused or unavailable classifier also
  waits for the next round, and so does a mail the classifier failed on and may
  retry; a mail it rejects, or gives up on after three tries, counts
  `label_failed` and the check moves on. A mail whose classification Claude
  rejected (unreadable answer, category outside the tags) or failed three times
  is not asked again for `LABEL_RETRY_DAYS` (30 days by default); it counts
  `unclassified` meanwhile. The check walks the mails once per run: it remembers
  the last mail it handled and resumes after it, so a mail is asked about at
  most once per run (besides those retries). It saves that place after each mail
  it asks Claude about and after each page of mails, so a crash or a storage
  error costs at most the mail in flight. The saved place never passes a mail
  whose label is still waiting for its group: a pass stopped, or ended by
  the provider, before writing a group goes back to the first mail of that group,
  and also saves how far it went. The next pass walks the mails up to there
  again only to write their labels: it does not adopt, fetch, classify or
  count them a second time. A mail that stops the check five passes in a row,
  because the provider refuses its label or its content for now each time,
  counts `label_failed` and the check goes on without it until the next
  resync. A classifier still paused when a
  resync that classifies resumes skips the check for that round, without listing
  the labels. A spent monthly budget ends the check instead, before it fetches
  any mail for the classifier: the mails left are counted `unclassified` and the
  resync is done, so the daily one goes on; a later manual resync takes them.
  The wait for the classifier is bounded too. A requested resync ends
  its check, with the rest counted `unclassified`, at once when the
  classifier fails for good (key refused, credit exhausted, key or
  token missing), and after `LABEL_STALL_HOURS` of a classifier that
  stays paused or unavailable otherwise (rate limit, overload,
  network). The hours measure how long the classifier has been
  blocked, not the length of the check, so a long check that makes
  progress is never cut; the time the sync is paused does not count,
  and lifting the pause restarts the wait, also for a check under
  way. The check counts
  `label_abandoned` once for the account and the audit log gets a
  `classification_abandoned` entry (actor `system:sync`, details
  `cause` (`permanent` or `stalled`), `unclassified` and `classifier`),
  so the daily resync can start again. A label listing that fails or is cut
  at the listing guard (1,000,000 ids) never reads a mail as unlabelled. On Gmail, the check adds
  one listing per tag: about 1,000 quota units for ten `Mailbot/*`
  labels on 100,000 mails, and 5 units per re-applied label.
- The sync and the resync stop cleanly with the server: mails in
  flight get up to 10 seconds to finish, the others are picked up at the
  next start. A pass cut by the stop leaves `last_sync_at` and
  `last_error` as they were; a cut full pass resumes at its phase. The
  label check of a resync stops before its next mail, and does not ask
  Claude about a mail it has fetched once the stop is raised.

Four routes, under `/api/v1`, all need the bearer token:

- `GET /sync` returns `paused`, `running` (a sync cycle is under way; a
  resync round does not count), `next_sync_at` (`null` while paused
  or running) and `waiting`: the inbox mails the server found and
  could not store yet, because the classifier is paused or the sync is
  catching up. No list shows them; `sync_changed` says when the number
  changes.
- `PUT /sync/paused` with `{"paused": true}` pauses the automatic sync
  for every device, the sync and the resync alike; `false` resumes it
  and runs a sync cycle and a resync round at once. The
  pause is stored, survives a restart and is audited as a `setting`
  entry.
- `POST /sync` asks for a sync now, also while paused, and answers `202`
  with `{"job_id": 42}`. Requests made before a cycle takes them share
  one job; follow it through the `job` events and `GET /jobs/{id}`.
- `POST /sync/resync` asks for a full resync of every connected
  account now, also while paused, and answers `202` with
  `{"job_id": 42}`. The job has the kind `resync`; its `counters` are
  `new` (mails stored), `moved`, `read` (read state changed), `gone`
  (marked gone), `back` (gone mails found again), `inventory_cut`
  (accounts whose inventory hit its cap) and `inventory_failed`
  (accounts whose inventory failed). The label check adds `labeled`
  (labels re-applied), `relabeled` (labels replaced because they
  disagreed with the stored category, see the label sync below),
  `adopted` (categories taken from a label),
  `classified` (mails classified by Claude), `unclassified` (mails left
  without a category: by an automatic resync, which never asks Claude,
  because the budget is spent, or because the classifier stayed
  unavailable), `simulated` (lost labels that
  dry-run mode did not re-apply; a mail classified in dry-run counts
  `classified` only) and `label_failed` (failed writes,
  fetches or label listings, and mails the classifier rejected or gave
  up on; a mail whose label write failed is counted once per run and
  not written again until the next run, even when a later pass of the
  run walks it again), `label_listing_cut` (accounts whose label
  listing was cut at least once during the job, so the mails absent from
  it were left until a complete listing; a run can take several passes,
  each listing again, but the job counts an account once) and
  `label_abandoned` (accounts whose label check ended without
  the classifier, see above). The prune adds `pruned` (rows removed
  from the index),
  `prune_waiting` (gone rows still within the 12 hour delay) and
  `prune_suspended` (accounts whose prune the breaker suspended). They
  add up over the whole run, whatever the number of rounds
  the check takes, and the check handles each mail once per run. One
  exception: a mail classified in a pass whose label write then ends
  the pass (the mailbox asks to reconnect or is unavailable) is counted
  `classified` in that pass and `labeled` in the next one. The
  request takes an optional body `{"confirm_prune": true}`, which
  accepts the missing mails of every account whose prune is suspended
  (`prune` of `GET /accounts`) before the resync starts; each
  confirmation is audited by the device, and the delay and inventory
  checks still apply. A second optional field, `{"sync_labels": true}`,
  adds the label sync to the label check: it walks every stored mail
  outside the trash and the gone mails, whatever its age, and the
  stored category replaces a label that disagrees with it (counted
  `relabeled`); a mail carrying several live `Mailbot/*` labels is
  rewritten to its category's label the same way (a label of a deleted
  tag next to the category's is left), and without `sync_labels` such
  a mail is left as it is. It writes labels in dry-run mode too,
  because the request is the user's own, and it sets at most 5,000 labels per pass
  (`labeled` and `relabeled` together), written in groups per tag like
  the label check's; the next passes resume the walk
  until it is done. The two fields can be sent together, and without
  `sync_labels` the label check is unchanged. A request
  made while a resync runs starts another one after it, and a
  `sync_labels` request made during a run applies to the next run, not
  to the one in progress; a request without it never turns a sync run's
  successor into a sync. While paused,
  a request runs one resync round; a run that round did not finish
  waits for the resume.

Outlook accounts sync, resync and import history as above, where these
notes name Gmail or its labels with these differences:

- A tag is the category `Mailbot: <key>`, the lock the category
  `Mailbot: Verrouillé`. The label check and the lock mirror list one
  category at a time.
- A move goes to the inbox, archive, junk or deleted items folder, or to
  a folder named by its path, whose missing levels are created. The trash
  is the deleted items folder: nothing is deleted.
- The unread state comes with every listed mail, so no listing of it can
  be cut.
- The inventory is one listing of every message, not one per folder. It
  leaves out drafts, the Outbox, the conversation history and the
  sync-issue folders. When it is cut at its cap, it concludes nothing
  about gone mails, places or read states.
- A mail is looked up by its id, then by its `Message-ID` when the id is
  no longer known.
- The reception date is Graph's `receivedDateTime`, with the same
  plausibility rule and first-seen fallback as Gmail.
- Labels are re-applied one mail at a time (no batch call).

IMAP accounts do too, with these differences:

- An id changes at every move: a mail is followed by its `Message-ID`. One
  without it that another client moves is seen as new.
- Moving a mail to a folder that does not exist makes the folder. Junk and
  trash must exist.
- Bridge sometimes fills its whole mailbox again. Meanwhile, a mail that is
  not back yet is not taken for gone: only a complete inventory concludes,
  after the usual 12 hours.

A client that waits for a mail says so with `POST /api/v1/sync/watch`: for 90
seconds, a cycle starts at most 15 seconds after the last one, whatever
`POLL_INTERVAL` is. The pause still wins.

`GET /api/v1/codes` lists the one-time codes (sign-in, verification) received in
the last 15 minutes. Rules find them in English and French mails as soon as the
server reads them, without waiting for Claude: only in the inbox, only when the
sender passed DMARC, and not when the mail leads to several codes. A code whose
mail turns out to be spam or phishing, or goes to the trash, is no longer
listed. The list is kept in memory only; the mails themselves are stored, their
subject and text included, as any other.

Every change of the status sends a `sync_changed` event. The sync polls:
the providers' push notifications are not used yet. What changed in the
webmail to older mails, or to mails outside the inbox and the junk
folder, is picked up by the next full resync, within
`RESYNC_INTERVAL_HOURS`, or at once on request.

#### History

By default the sync pass reads only recent mail: the inbox and the
Sent folder over the index window, the junk folder over its own. The
history switch of an account (`history_enabled`, off by default, one
per account) adds a background task that indexes the rest, so search
and the unified mailbox know the whole mailbox: the inbox older than
the window, the archive, and the user's folders or labels. Sent,
drafts, chats, junk and trash are not in its scope.

- It lists the whole mailbox on each pass and stores the mails it does
  not know yet, with their read state and location as in the mailbox.
  It never calls Claude, applies no rule or action, writes nothing to
  the mailbox and adds no audit entry per mail; a live Mailbot tag on
  the mail is adopted as its category, otherwise it has none.
- A pass runs to the end, one account at a time, then again a day after
  it ended, to catch the mail a provider filter files straight into a
  label. A pass that failed is tried again 30 minutes after it failed.
  A pass interrupted by a restart runs again at once.
  When the mailbox refuses a fetch for a while (a rate limit, an
  outage), the pass waits and fetches the same mail again: the time the
  provider asks for, else 30 seconds doubled at each try, at most
  5 minutes. It gives up with `unavailable` after 5 waits for one mail,
  or when the provider asks for more than 5 minutes.
- It runs apart from the sync cycle and ignores both the sync pause and
  the dry-run mode: only its own switch stops it. Switching off stops
  the pass at its next checkpoint (every 25 mails, or during a wait)
  and deletes nothing.
- The first pass on a large mailbox can take hours and makes the
  database grow, which is why the switch is off by default.
- `history` in each account tells where it stands: `running` and
  `job_id` (the pass's `history_index` job, see Jobs and events),
  `indexed` (mails stored by history passes, all passes summed),
  `last_run_at`, `done_at`, `next_run_at` (`null` while a pass runs or
  when the switch is off) and `error`: `null`, or one of
  `reconnect`, `unavailable`, `listing_failed`, `too_many_failures`
  (the pass was aborted), `mails_failed` (the pass completed, but some
  mails could not be fetched; they are retried the next day) and
  `listing_cut` (the mailbox has more than 500,000 mails: what was
  listed is indexed).

### Classify on a Claude subscription

With `CLASSIFIER_BACKEND=claude-code`, the server classifies through the
Claude Code CLI (`claude -p`) on a Claude subscription instead of an API
key. The CLI must be installed on the server and found in the server's
`PATH` (the CLI gets that `PATH`), or its location set in
`CLAUDE_CODE_PATH`.

1. On a machine with a browser, run `claude setup-token` and copy the
   token it prints.
2. Put it in `.env`, then restart the server:

   ```bash
   CLASSIFIER_BACKEND=claude-code
   CLAUDE_CODE_OAUTH_TOKEN=<the token>
   ```

The CLI runs with no tools, settings, MCP servers, commands or stored
session, with `DATA_DIR/claude-code/` as its home (created with mode
`0700`). `CLAUDE_MODEL`, `CLAUDE_EFFORT` and `MAX_BODY_CHARS` apply as
with the API. Subscription calls are not counted by `CLAUDE_BUDGET`, but a budget
already reached by API calls that month blocks the subscription too.
When the subscription's usage limit is reached, the sort pauses until the
limit ends (`paused_until` in `GET /api/v1/classifier/status`).

### Connect Gmail

The server reaches Gmail through your own Google Cloud project, so no
third party holds your mail or your tokens.

1. In the [Google Cloud console](https://console.cloud.google.com/),
   create a project and enable the Gmail API.
2. Configure the OAuth consent screen and set its publishing status to
   "In production". In "Testing", Google expires refresh tokens after 7
   days and every account would have to be reconnected weekly.
3. Add the scope `https://www.googleapis.com/auth/gmail.modify` and no
   other: it reads, labels and moves mail, and cannot delete it for good.
4. Create an OAuth client of type "Web application" and register the
   redirect URI `$BASE_URL/oauth/google/callback` (the exact URL to
   register in Google Cloud).
5. Expose the server over HTTPS on your tailnet with `tailscale serve`;
   `BASE_URL` is then `https://<machine>.<tailnet>.ts.net`. Google
   refuses plain-HTTP redirect URIs other than `localhost`.
6. Put the three variables in `.env`, then restart the server:

   ```bash
   GOOGLE_CLIENT_ID=<the client ID>
   GOOGLE_CLIENT_SECRET=<the client secret>
   BASE_URL=https://<machine>.<tailnet>.ts.net
   ```

The startup log line "store ready" shows `gmail = true` once the
connector is wired. Then connect the mailbox from the app: Settings,
Accounts, "Connect an account".

Registering a redirect URI on a `ts.net` name is still to be confirmed
with a real Google project. The adapter is described in
[its README](server/crates/adapters/gmail/README.md).

### Connect Outlook

The server reaches Outlook.com, Hotmail and Microsoft 365 mailboxes
through Microsoft Graph, with your own app registration, so no third
party holds your mail or your tokens.

The server connects Outlook mailboxes and sorts them as it sorts Gmail's:
sync, full resync, history. Outside dry-run [Mode](#mode), it moves and
tags Outlook mails like Gmail's. In dry-run, what you ask for yourself,
such as the label sync, still writes. The mode is the same for every
account.

You need an Azure account with a tenant; its default directory is enough,
also when the mailbox is a personal one.

1. In the [Microsoft Entra admin center](https://entra.microsoft.com/),
   open "Entra ID > App registrations > New registration". As supported
   account types, choose "Any Entra ID Tenant + Personal Microsoft
   accounts": the server signs in through the `common` endpoint.
2. Add a redirect URI of the platform "Web":
   `$BASE_URL/oauth/microsoft/callback`, exactly: the path is
   case-sensitive. `BASE_URL` is the HTTPS name given by
   `tailscale serve`, as for [Gmail](#connect-gmail). Plain HTTP works on
   `localhost` only: the portal refuses `http://127.0.0.1`.
3. Under "Certificates & secrets", create a client secret and copy its
   value (not its ID), shown only once. The secret expires, after 24
   months at most. Once it has, no account can be connected or
   refreshed (`outlook_oauth_client_rejected`): create a new one, put it
   in `.env` and restart the server.
4. Under "API permissions", add the delegated Microsoft Graph
   permissions `offline_access`, `User.Read`, `Mail.ReadWrite` and
   `Mail.Send`. `Mail.Send` is asked so that sending, when it comes, needs
   no reconnection; nothing sends today, and an account that does not
   grant it still connects. A work account may need an administrator's
   consent.
5. Put the three variables in `.env`, then restart the server:

   ```bash
   MS_CLIENT_ID=<the application (client) ID>
   MS_CLIENT_SECRET=<the client secret value>
   BASE_URL=https://<machine>.<tailnet>.ts.net
   ```

The startup log line "store ready" shows `outlook = true` once the
connector is wired. Then connect the mailbox from the app, as for Gmail.

Removing an account forgets its tokens but does not withdraw the consent
you gave: Microsoft offers no way to revoke one application's grant from
the server. Withdraw it yourself, on the
[consent page](https://account.live.com/consent/Manage) for a personal
account, or in [My Apps](https://myapps.microsoft.com/) for a work
account.

Connecting, reading and sorting have been tried on personal accounts. A
work or school account has not been tried yet. The adapter is described in
[its README](server/crates/adapters/outlook/README.md).

### Connect Proton Mail or another IMAP mailbox

The server reaches Proton Mail through Proton Mail Bridge, and any other
mailbox over IMAP. It needs no variable: each account keeps its own server,
user name and password, encrypted with the [secret key](#secret-key).

For Proton Mail, install Bridge on the machine that runs the server, sign in
to your Proton account in it, and take the IMAP settings it shows: host
`127.0.0.1`, port 1143, `STARTTLS`, and Bridge's own user name and password,
not Proton's. In a container, `127.0.0.1` is the container itself: share the
network of the machine that runs Bridge.

For another mailbox, use the IMAP settings of your provider, often port 993
with `tls`. Many providers ask for an application password. The server must
have the `MOVE` extension.

In the app, open Settings, Accounts, "Connect an account", then choose
Proton Mail or another mailbox. When the certificate is unknown, the app shows
its fingerprint, to compare with the output of the command of step 2 below
for Bridge, or with the one the provider gives for another mailbox: on the
server's own network, an interceptor would fool the command too.

With the API:

1. Send the settings with a device's token. `read -rs` keeps the password out
   of the shell's history:

   ```bash
   read -rs PASSWORD && export PASSWORD
   jq -n '{email: "ann@example.com", host: "127.0.0.1", port: 1143,
           tls: "starttls", username: "ann@example.com",
           password: env.PASSWORD}' |
     curl -s "$BASE_URL/api/v1/accounts/imap" -H "Authorization: Bearer $TOKEN" \
       -H 'Content-Type: application/json' -d @-
   ```

2. Bridge signs its own certificate, so the first answer is
   `{"status": "certificate_unknown", "fingerprint": …}`. No password was sent
   to it. Compare the fingerprint with Bridge's:

   ```bash
   openssl s_client -starttls imap -connect 127.0.0.1:1143 </dev/null 2>/dev/null |
     openssl x509 -outform DER | sha256sum
   ```

3. Send the same request with `"certificate": "<fingerprint>"`. The answer is
   `{"status": "connected", "account_id": …}`.

- `authserv_id` (optional) is the name your provider writes at the start of
  the `Authentication-Results` headers. Without it, no sender of a generic
  mailbox counts as [known](#trusted-senders). Proton Mail does not need it.
- Tags and the lock are labels `Mailbot: …` on Proton Mail. Elsewhere they are
  IMAP keywords, which most webmails do not show; a server or a folder that
  accepts none is sorted without them, and a lock set from the app stays on
  the server.
- When Bridge gets another certificate, for instance after a reinstallation,
  the account shows as unavailable (`provider_unavailable`): reconnect it.
- Bridge blocks logins for a while after three refusals. It also refuses an
  account it is still loading: wait before trying again.

Connecting, reading and sorting have been tried on Dovecot, and on Bridge with
a simulated Proton server, not yet on a real Proton account (#188). The
adapter is described in [its README](server/crates/adapters/imap/README.md).

### Accounts

The mailboxes the server sorts. In the app, Settings, Accounts connects,
reconnects and removes them, and shows what went wrong at the last sync.
Open the app at the address of `BASE_URL` to connect Gmail or Outlook: the
consent page comes back there, and at another address the browser is not
paired (the account is connected all the same).

Every route is under `/api/v1` and needs
the bearer token.

- `GET /accounts` lists the accounts (`status` is `connected` or
  `needs_reconnect`, `last_error` a snake_case code or `null`, `prune`
  the state of the last prune run, see [Sync](#sync)) and
  `connectable`, the providers a new account can use: `"imap"` always,
  `"gmail"` once the Google variables are set, `"outlook"` once the
  Microsoft ones are.
- `POST /accounts/connect` with `{"provider": "gmail"}` or
  `{"provider": "outlook"}` returns `{"authorize_url": …}`, the
  provider's consent page, valid ten minutes and single use;
  `422 provider_not_configured` without that provider's variables.
- `POST /accounts/{id}/reconnect` does the same for an existing account;
  the provider must grant the same address. Both answer
  `422 provider_uses_password` for `imap`.
- `POST /accounts/imap` connects an IMAP mailbox (see
  [above](#connect-proton-mail-or-another-imap-mailbox)). It answers `200`
  with a `status`: `connected`, or `certificate_unknown` with the
  `fingerprint` to confirm. It tries the login once and may take 30 seconds.
  Errors: `login_refused`, `server_unsupported` (no `STARTTLS` or no `MOVE`)
  and `invalid_request` (422), `provider_unavailable` (503), `account_exists`
  and `account_removing` (409).
- `POST /accounts/{id}/reconnect/imap` takes the same fields without `email`,
  the password included, and answers `reconnected`.
- `DELETE /accounts/{id}` answers `202 {"job_id": …}`: the account
  disappears at once, then an `account_removal` job revokes its grant
  (Outlook: only forgets its tokens, see
  [Connect Outlook](#connect-outlook); IMAP: only forgets its password) and deletes its mails from the
  server (never from the mailbox). The job follows the usual `/jobs/{id}`
  and event stream; if the server stops before it ends, the next start
  resumes the removal as a new job.
- `PUT /accounts/{id}/history` with `{"enabled": true}` turns the
  import of the account's older mail on or off (see History under
  Sync). Sending `true` to an account already on resets the last
  complete pass and the error, so a new pass starts at once; if a pass is
  running, that pass counts as the new one. The answer is the account,
  with its `history` state.

After consent, the provider sends the browser to
`GET /oauth/google/callback` or `GET /oauth/microsoft/callback`, outside
`/api/v1`: they need no token and are not in the OpenAPI contract. They
always answer `303` to
`/accounts/oauth?result=<outcome>`, with `Referrer-Policy: no-referrer`;
`<outcome>` is `connected`, `reconnected`, `denied`, `expired`,
`scope_missing`, `account_mismatch`, `account_removing`, `unavailable`
or `failed` (a `state` sent to the other provider's callback is
`expired`). A success also publishes `accounts_changed` on the event
stream. Pending consents live in memory: after a restart the callback
answers `expired`. Neither the callback's query nor `authorize_url` is
ever logged.

### Language

The language setting drives the client interface and the text Claude
writes for the user (summaries and reasons). It is shared by every
device. Two routes, under `/api/v1`, both need the bearer token:

- `GET /settings/language` returns `{"language": "fr"}`. `language` is
  `null` until a language is chosen: the client then follows its own
  locale.
- `PUT /settings/language` with `{"language": "en"}` or
  `{"language": "fr"}` stores the choice and returns it. Any other value
  is a `422` `invalid_request`. Every connected client receives a
  `settings_changed` event and reloads the setting.

### Mode

The mode is `dry_run` (change nothing in the mailboxes, except actions the
user asked for) or `active`. `DRY_RUN` gives the default; a mode chosen
in the app (Settings, Sorting) or through the API replaces it, for every
device. Two routes, under `/api/v1`, both need the bearer token:

- `GET /settings/mode` returns `{"mode": "dry_run"}`: the stored mode,
  else the default.
- `PUT /settings/mode` with `{"mode": "dry_run"}` or
  `{"mode": "active", "confirm": true}` stores the choice and returns it.
  Going active without `confirm: true` is a `409` `confirmation_required`;
  any unknown mode is a `422` `invalid_request`. When the mode changes,
  every connected client receives a `settings_changed` event and the
  change is recorded in the audit log.

The stored mode wins over `DRY_RUN`: at startup the server logs a warning
when the two differ. Simulated decisions are not replayed when the mode
goes active (see [#109](https://github.com/cyboooooorg/unified-mailbox/issues/109)).
In dry-run, muted conversations and the user's own actions still apply, and
so will the rules and the confirmed-spam purge as they land: they are actions
the user asked for.

### Mails and folders

The mails of every account, in one list. The routes are under `/api/v1`, and
need the bearer token, except the two under `/mail-views` and
`/attachments/download`:

- `GET /mails` returns `{"items": […], "total": 12, "next_before": "…"}`,
  newest first, 50 mails at a time (`limit`, up to 200). Pass `next_before`
  as `before` to get the next page: a mail that arrives meanwhile shifts
  nothing.
- `GET /conversations` takes the same parameters and groups these mails, 50
  conversations at a time: `{"items": [{"id": 31, "mails": […], "count": 4,
  "participants": ["Alice", "Bob"], "user_wrote": true}], "total": 8,
  "next_before": "…"}`. `mails` holds the mails of the conversation that match,
  newest first, as `GET /mails` gives them; the order and the next page follow
  the first one. `count`, `participants` (the last three who wrote) and
  `user_wrote` are about the whole conversation but the trash. `total` counts
  conversations.
- `GET /mails/counts` takes the same filters and returns how many mails match,
  in all and by tag: `{"total": 5, "tags": [{"tag": "work", "count": 3},
  {"tag": null, "count": 2}]}`. `null` is the mails without a tag.
- `GET /mails/senders` takes the same filters and returns who sent the mails
  that match, most mails first: `{"senders": [{"address":
  "news@example.com", "name": "Example News", "count": 41}]}`. `limit` is how
  many senders, and `name` is the one on the newest of these mails.
- `GET /folders` returns the user folders that hold a mail the server knows,
  as `{"folders": [{"account_id": 1, "path": "Clients/Acme"}]}`. Folders fill
  up with history indexing, which is off by default.
- `GET /mails/{id}` returns one mail: the fields of a list item without
  `preview`, and those below. It is read from the index, so it answers even
  when the mailbox is out of reach. `404` for an unknown mail, or one whose
  account is being removed.

| Field of `/mails/{id}` | Meaning |
| --- | --- |
| `authenticated` | The mail passed DMARC |
| `reason` | The classifier's reason, `null` when the classifier gave none |
| `gone_since` | When the mail went missing from the mailbox, or `null` |
| `text` | The stored text, `null` when the mail has no text stored |
| `text_truncated` | The text reached the 50,000 characters kept |
| `formatted` | The mail may be shown as HTML |
| `corrected` | `null`, or `{"from": "spam", "by_claude": true}` once you corrected its tag: the first one (`null` for none), and whether Claude had chosen it rather than the mailbox |

`formatted` is `false` for a mail in the junk folder or flagged as phishing.
Otherwise it is `true` for a mail rescued from junk, and for any other mail
neither first seen in junk nor tagged `spam`.

- `GET /mails/{id}/conversation` returns the mails of its conversation, sent
  ones included, as `{"mails": […], "total": 4}`: the items of `GET /mails`,
  oldest first. What is in the trash is left out, except the mail asked for.
  `mails` stops at the 100 newest, `total` counts them all. A mail that its
  mailbox puts in no conversation is alone. Read from the index too, with the
  same `404`.
- `POST /mails/{id}/view`, without a body, reads the HTML of a mail from its
  mailbox, makes it safe to show and answers with the address of a document:

  ```json
  {
    "document": {
      "url": "/api/v1/mail-views/document?t=…",
      "url_with_images": "/api/v1/mail-views/document?t=…&images=1",
      "expires_at": "2026-12-28T10:10:00Z"
    },
    "load_images": false,
    "remote_images": 12,
    "shown_images": ["3"],
    "links": [{ "text": "Our shop", "url": "https://shop.example/" }],
    "truncated": false
  }
  ```

  `document` is `null` when the mail has no HTML to show: show its text.
  `truncated` tells that the mail was too long and was cut. Asking again
  returns the same document while it has 5 minutes left.

  `remote_images` counts the images the mail points to on the internet, 100 at
  most. `url` leaves them out; `url_with_images` shows them, and is `null`
  without any. Loading them tells the sender that the mail was opened: do it
  when the user asks, or at once when `load_images` is `true`, which means that
  the sender is trusted and the mail passed DMARC.

  `shown_images` holds the `id` of each file of the mail that the document shows
  as an image: leave those out of the list of its files (below).
- `GET /mail-views/document?t=…` is that document. It needs no bearer token,
  since an iframe sends none: load it in one with
  `sandbox="allow-same-origin"`, and never with `allow-scripts`. The address
  works for 10 minutes, until the device is revoked, the mail may no longer
  be shown as HTML, or the server restarts; then it answers an empty `404`.
- `GET /mail-views/image?t=…&n=…` is an image of the mail, which the document
  names itself. It works as long as the document. The mail holds 100 of them
  at most, 3 MB each and 8 MB in all. The server fetches the remote ones: 5 MB
  each, over HTTPS and from the public internet only, 4 at once for a mail.
  Both kinds are limited to 50 million pixels each and 100 million in all, and
  the remote ones to 30 MB in all.
  Remote ones not received 20 seconds after the first one was asked for answer
  an empty `404`, until `POST /mails/{id}/view` is called again. The log tells
  why an image failed, without its address. What is refused is in
  the [README of `remote-images`](server/crates/adapters/remote-images/README.md).

| Error of `/mails/{id}/view` | When |
| --- | --- |
| `403 formatted_view_refused` | `formatted` is `false` |
| `404 not_found` | Unknown mail, or its account is being removed |
| `409 mail_missing` | The mailbox no longer has the mail |
| `503 provider_unavailable` | The mailbox is out of reach, refuses, must be reconnected, or took more than 30 seconds |

In the document no script runs, no link can be clicked and the browser loads
nothing from the internet: remote images come through the server, or show only
their `alt` text. The real address of each link is in `links` and shows on
hover. How the HTML is sanitized is described in the [README of
`mail-html`](server/crates/adapters/mail-html/README.md).

The files of a mail are read from its mailbox when asked for, and nothing is
written on the server's disk:

- `GET /mails/{id}/attachments` lists them, in the order of the mail:

  ```json
  {
    "files": [
      {
        "id": "2",
        "name": "invoice.pdf",
        "size": 184000,
        "warning": null,
        "download": "yes",
        "in_text": false
      }
    ],
    "complete": true
  }
  ```

  `name` is cleaned, safe to show and to save under. `size` is an estimate, or
  `null`. `warning` is `dangerous_mail` (the mail may only be shown as text),
  `risky_type` (the file may run code) or `null`. `download` is `yes`,
  `too_large` (over 50 MB) or `cloud_link` (a link to a file kept elsewhere:
  open it in its mailbox). The list takes 2 minutes at most.

  `in_text` marks an image that the text of the mail refers to. Only the
  formatted view knows whether it shows it: leave out the files named by
  `shown_images` of `POST /mails/{id}/view`, and show the others once the view
  has answered, or failed.

  `complete` is `false` when the mail may have other files, which only its
  mailbox shows: past 1,000 attachments on Outlook; past 10,000 parts or 64
  levels where an IMAP message is read whole, as behind Proton Mail Bridge.
- `POST /mails/{id}/attachment-links` with `{"attachment_id": "2"}` reads the
  file and answers `{"url": "/api/v1/attachments/download?t=…",
  "expires_at": "…"}`. A file with a `warning` also needs `"confirmed": true`.
  The answer comes once the file is read: 2 minutes at most for the list of the
  mail, then 2 for the file. Two files are read at once, so a third also waits
  for its turn.
- `GET /attachments/download?t=…` is the file, as
  `application/octet-stream` to be saved. It needs no bearer token, and works
  more than once for 5 minutes. It answers an empty `404` once expired, when
  the device is revoked, when the mail became dangerous since (unless the
  warning you confirmed for the link was `dangerous_mail`), after a restart, or when the server dropped the file to keep
  100 MB of them at most in memory.

| Error of `/attachments` and `/attachment-links` | When |
| --- | --- |
| `404 not_found` | Unknown mail, or its account is being removed |
| `404 attachment_not_found` | The mail has no such file |
| `409 mail_missing` | The mailbox no longer has the mail |
| `409 attachment_not_downloadable` | The file is a link to one kept elsewhere |
| `409 confirmation_required` | The file has a warning, without `confirmed` |
| `413 attachment_too_large` | The file is over 50 MB, or the mail is too large to be read whole where it must be (the list answers it too) |
| `503 provider_unavailable` | The mailbox is out of reach, refuses, must be reconnected, or took more than 2 minutes to list the files or to give one |

| Parameter of `/mails` | Keeps |
| --- | --- |
| `location` | `inbox`, `archive`, `junk`, `sent` or `trash` |
| `folder` | `<account id>:<path>`, its subfolders included |
| `account_id` | The mails of the account |
| `tag`, `untagged=true` | The mails with the tag, or with none |
| `unread`, `locked`, `gone` (`=true`) | Only those mails |
| `muted=true` | Only the mails of the muted conversations |
| `hide_spam=true` | All but the `spam` tag and suspected phishing |
| `phishing=true` | Only suspected phishing |
| `tagged=true` | Only the mails with a tag |
| `sort_failed=true` | Only the mails that could not be sorted: Claude refused or failed, or the budget was spent |
| `to_reply=true` | Only the mails that wait for your answer |
| `waiting=true` | Only the mails you sent that wait for a reply |
| `left_out` | `true`: only the mails left out of the statistics; `false`: only the others |
| `sender` | The mails of this exact address, whatever the case |
| `from` | The mails whose sender, name or address, has every word of the value |
| `text` | The mails that have every word of the value in their subject, sender, body or summary |
| `since`, `until` | Received from `since`, and before `until` (RFC 3339) |

`location`, `folder`, `account_id` and `tag` may repeat. Values of one group
widen the list (`location` and `folder` are one group), and groups narrow each
other. Without a `location` nor a `folder`, the trash, the sent mails and the
junk are left out; with `waiting`, only the trash is.

A mail is **to reply** when Claude said that it expects an answer, it is in the
inbox, received in the last `REPLY_DAYS`, neither spam nor phishing, and you
have not written later in its conversation. Only the newest such mail of a
conversation counts. A mail you sent is **waiting** when it is the last of its
conversation for `FOLLOWUP_DAYS`, and for 60 days at most, unless nobody can
answer it: it went to your own accounts or to no-reply addresses. A muted or
settled conversation is neither. The fields `to_reply` and `waiting` of a mail
say so. An answer counts once synced, and one that the mailbox files directly
in a folder is not seen.

`text` and `from` may repeat too, up to 10 times each, with 200 characters at
most and at least a letter or a digit. Accents and case are ignored, and a word
finds the words it starts: `fact` finds `Facture`, `zon` does not find
`amazon`. Several `text` narrow the list; several `from` widen it, together with
`sender`.

```bash
curl -s "$BASE_URL/api/v1/mails?location=inbox&unread=true&hide_spam=true" \
  -H "Authorization: Bearer $TOKEN"
```

Two routes mark mails read or unread. The mailbox is written first, then the
index, in dry-run mode too, and each change is in the audit log:

- `PUT /mails/{id}/read` with `{"read": true}` answers `204` once the mailbox
  has taken it, `404` for a mail that no longer exists, and `503`
  (`provider_unavailable`) when the mailbox is out of reach, must be
  reconnected or refuses; nothing changed then.
- `POST /mails/read` with `{"ids": [7, 8], "read": false}`, 1 to 1,000 ids,
  answers `202` with the id of a `mails_read` job. A mail that fails, or that
  no longer exists, counts in `failed` and the others go on.

Mails are moved the same way: in the mailbox first, in dry-run mode too, and
each move is in the audit log. Nothing is ever deleted for good.

- `POST /mails/move` with `{"ids": [7, 8], "to": "archive"}`, 1 to 1,000 ids,
  answers `202` with the id of a `mails_move` job. `to` is `archive`, `inbox`,
  `junk` or `trash`. The job counts `moved` and `skipped`: a mail already
  there, one the user sent, or one in the trash, which it leaves for the inbox
  only. The others are in `failed`, and are not tried again.
- `POST /mails/moves/{job_id}/undo` puts back what that job moved, in a
  `mails_move_undo` job, even while it runs. A mail moved since stays where it
  is (`skipped`). It works once (`409`, `move_already_undone`), until the job
  is forgotten, 30 days after it ended.
- `GET /mails/archive-sender?sender=news@example.com` counts the mails of an
  address in the inbox of every account, the locked ones aside, and
  `POST /mails/archive-sender` with `{"sender": "news@example.com"}` archives
  them in a `mails_move` job.
- `POST /mails/{id}/trust-sender` always accepts the sender of a mail: it
  trusts its domain, or its address on a public webmail domain (see
  [Trusted senders](#trusted-senders)), then moves to the inbox, in a
  `mails_move` job, this mail when it is in the junk, and the other junk mails
  of that sender in every account. Those others stay when they failed DMARC,
  are flagged as phishing, were confirmed as spam or are locked. It answers
  `409` with `sender_not_verified` when the mail itself failed DMARC, has no
  sender or is flagged as phishing, and with `mail_sent` for one you sent.
  Undoing the job also stops trusting the sender, unless it was trusted
  before. `GET` on the same path says what it would do: the `pattern` and its
  `kind`, whether it is already `trusted`, `rescues_mail`, and the number of
  `others`.

Two routes lock and unlock mails. Claude does not move a locked mail, and
"archive all" from a sender leaves it, even one locked while it runs. The mail
is still sorted and tagged, and you can still move it. The server holds the
lock first, so it protects the mail even when the mailbox is out of reach; the
lock is then written there, in dry-run mode too. Each change is in the audit
log (`locked`, `unlocked`):

- `PUT /mails/{id}/lock` with `{"locked": true}` answers `200` with
  `{"mailbox": "written"}`; `waiting` when the mailbox did not take it (the
  server tries again at each pass), `unsupported` when it cannot hold it
  where the mail is. It answers `404` for a mail that no longer exists, or is
  missing from its mailbox.
- `POST /mails/lock` with `{"ids": [7, 8], "locked": false}`, 1 to 1,000 ids,
  answers `202` with the id of a `mails_lock` job. The job counts `waiting`
  and `unsupported`; only the mails not found are in `failed`.

One route mutes the conversation of a mail: what it left in the inbox is
archived, but the locked mails, and what comes next in it is archived as it
arrives, without Claude, in dry-run mode too. Replying does not unmute it. Each
change is in the audit log (`muted`, `unmuted`):

- `PUT /mails/{id}/mute` with `{"muted": true}` answers `200` with
  `{"job_id": 12, "archiving": [7, 8]}`: the `mails_move` job and the mails it
  archives, `null` and `[]` when there is none. A mail its mailbox refuses to
  archive stays in the inbox and counts in `failed`. The answer is `404` for a
  mail that no longer exists, `409` (`no_conversation`) for one whose mailbox
  gives it no conversation.
- `{"muted": false}` unmutes it and moves nothing. To take a mute back, unmute,
  then undo the job with `POST /mails/moves/{job_id}/undo`.

On IMAP, a conversation is read from the `References` and `In-Reply-To` headers:
a reply sent without them starts a new one, which is not muted.

Three routes correct what Claude said of a mail you received. None of them
moves it: a mail tagged `spam` stays in the inbox, and one of the junk given
another tag stays there. They apply in dry-run mode and to locked mails too,
and drop the move Claude had planned and not applied yet. The archiving of a
muted conversation is kept. A mail you sent answers `409` (`mail_sent`), one
that no longer exists or is missing from its mailbox `404`. Each change is in
the audit log (`corrected`, `phishing_flagged`, `phishing_cleared`,
`spam_confirmed`, `spam_unconfirmed`):

- `PUT /mails/{id}/tag` with `{"tag": "work"}` writes the tag in the mailbox,
  then in the index. It answers `200` with what it replaced,
  `{"before": {"tag": "spam", "is_phishing": true}}`: sending `before` back
  undoes it. A tag other than `spam` clears the phishing flag, unless
  `is_phishing` is given. `"tag": null` puts back no tag; it is refused on
  a mail that has one and was never corrected. The answer is `422` (`unknown_tag`) for any other
  key that is not one of the tags, `unknown` included, and `503`
  (`provider_unavailable`) when the mailbox does not take the tag or its
  answer is lost: nothing changed in the index then.
- `PUT /mails/{id}/phishing` with `{"phishing": false}` clears the flag, or
  sets it, and answers `204`. Nothing changes in the mailbox.
- `POST /mails/confirm-spam` with `{"ids": [7, 8], "confirmed": true}`, 1 to
  1,000 ids, says that mails of the junk are spam. They stay in the junk, and
  nothing changes in the mailbox. It answers `200` with `{"changed": [7]}`; the
  mails outside the junk or already confirmed are left alone. Moving a mail to
  the junk confirms it too. In the lists, `spam_confirmed` says so.

Once a mail is corrected away from `spam`, its sender is known: Claude no
longer sends its mails to the junk, as long as they pass DMARC and
`PROTECT_KNOWN_SENDERS` is on. This ends if that mail is tagged `spam` again,
flagged as phishing or confirmed as spam.

`POST /mails/leave-out` with `{"ids": [7, 8], "left_out": true}`, 1 to 1,000
ids, leaves mails out of the statistics; `false` counts them again. The mark is
kept by the server only: nothing changes in the mailbox, and the action Claude
had planned stays. The lists and the counts still have these mails, unless they
are asked with `left_out=false`. The answer is `200` with `{"changed": [7]}`: one
of the sent folder, or already so, is left alone. A mail missing from its mailbox is
marked too, since it still counts. In the lists, `left_out` says so. The audit
log has one entry for each mail changed (`left_out`, `counted_again`).

`POST /mails/settle` with `{"ids": [7], "settled": true}`, 1 to 1,000 ids, says
that nothing more is expected of the conversations of these mails, up to each
of them: they are no longer to reply, nor waiting. A later mail can be, again.
Nothing changes in the mailbox. The answer is `200` with `{"changed": [5, 7]}`,
the earlier mails of the conversations included. To undo, send these ids with
`false`, which changes only the mails named, in several requests over 1,000. The
audit log has one entry for each mail named that changed (`settled`,
`unsettled`).

```bash
curl -s -X POST "$BASE_URL/api/v1/mails/move" \
  -H "Authorization: Bearer $TOKEN" -H "Content-Type: application/json" \
  -d '{"ids": [7, 8], "to": "archive"}'
```

### Tags

Tags are the categories mail is sorted into. The server creates eight
default tags at its first start (`important`, `personal`, `work`,
`transaction`, `notification`, `newsletter`, `promotion`, `spam`). A
default tag is stored with a `null` name and description: the client then
shows its own translated text, until the user edits it. Every route, under
`/api/v1`, needs the bearer token:

- `GET /tags` lists the tags in display order, each with its `key`,
  `name`, `description`, `color`, `is_default`, `deletable` and
  `mail_count` (mails in the tag, trash excluded).
- `POST /tags` creates a tag and answers `201`. The `key` is derived from
  the name (`Travel` gives `travel`) and never changes afterwards, even
  when the tag is renamed. `color` is optional (`#rrggbb`, grey by
  default).
- `PUT /tags/{key}` replaces the whole tag: `name`, `description` and
  `color` are all required. On a default tag, `null` for the name or the
  description resets it to the translated default; on any other tag it is
  a `422`.
- `DELETE /tags/{key}` answers `204`. The tag's mails become
  uncategorized, or are filed under the tag named by `?move_to=<key>`.
  An unknown, reserved or identical `move_to` is a `422`.

```bash
TOKEN=um_...
curl -H "Authorization: Bearer $TOKEN" http://127.0.0.1:8000/api/v1/tags
curl -H "Authorization: Bearer $TOKEN" -H "Content-Type: application/json" \
  -d '{"name": "Travel", "description": "Trips and bookings."}' \
  http://127.0.0.1:8000/api/v1/tags
curl -X PUT -H "Authorization: Bearer $TOKEN" -H "Content-Type: application/json" \
  -d '{"name": null, "description": null, "color": "#1971c2"}' \
  http://127.0.0.1:8000/api/v1/tags/work
curl -X DELETE -H "Authorization: Bearer $TOKEN" \
  "http://127.0.0.1:8000/api/v1/tags/promotion?move_to=newsletter"
```

Three errors answer `409`: `tag_name_taken` (another tag has the name,
compared without case), `tag_protected` (`spam` can be renamed but not
deleted) and `tag_in_use` (the tag is listed in `ARCHIVE_CATEGORIES`).
Every change sends a `tags_changed` event to the connected clients.

### Trusted senders

A trusted sender is an address (`name@example.com`) or a domain
(`example.com`, which also covers its subdomains) whose mail is trusted.
A trusted sender counts only when the mail passed DMARC.
The list holds the patterns of `TRUSTED_SENDERS`, which show up as
`config` and cannot be removed here, then the ones added through the API
(`user`). A pattern is trimmed and lowercased, and one leading `@` is
dropped (`@Example.COM` is `example.com`). A webmail domain such as
`gmail.com` is refused, an address on it is accepted. Every route, under
`/api/v1`, needs the bearer token:

- `GET /trusted-senders` lists the patterns, configured ones first, each
  with its `pattern`, `kind` (`address` or `domain`), `source` (`config`
  or `user`) and `created_at` (`null` for `config`).
- `POST /trusted-senders` with `{"pattern": "..."}` trusts a sender and
  answers `201` with the item. An invalid pattern is a `422`
  `invalid_request` whose message is `pattern_empty`,
  `pattern_invalid_address`, `pattern_invalid_domain` or `public_domain`.
- `DELETE /trusted-senders/{pattern}` answers `204`. The path is parsed
  like the body (`%40Example.COM` removes `example.com`); an invalid
  pattern is a `422`, an unknown one a `404`.

`POST /mails/{id}/trust-sender` trusts the sender of a mail and takes its
mails out of the junk.

```bash
curl -H "Authorization: Bearer $TOKEN" http://127.0.0.1:8000/api/v1/trusted-senders
curl -H "Authorization: Bearer $TOKEN" -H "Content-Type: application/json" \
  -d '{"pattern": "example.com"}' \
  http://127.0.0.1:8000/api/v1/trusted-senders
curl -X DELETE -H "Authorization: Bearer $TOKEN" \
  http://127.0.0.1:8000/api/v1/trusted-senders/example.com
```

Two errors answer `409`: `trusted_sender_exists` (the pattern is already
trusted, stored or configured) and `trusted_sender_from_config` (the
pattern is set in `TRUSTED_SENDERS`). Every change sends a
`trusted_senders_changed` event to the connected clients.

### Audit log

Every change made through the API or the command line is recorded: who
made it, what it touched, and the values before and after. Entries hold
codes and values, never a sentence; the client translates them, and the web
client shows them under Settings, Audit log.
`GET /api/v1/audit` (bearer token) lists them, newest first, a page at a
time. It is the first paginated list of the API, and its convention is
the one to follow: `limit` (1 to 500, 50 by default) sets the page size,
`next_before` in the answer is the `before` of the next page, and it is
`null` on the last page. A cursor stays valid while new entries arrive.

The server deletes the entries older than `AUDIT_RETENTION_DAYS` (30 by
default) at startup, then every 24 hours. Each purge records an entry
(actor `system`/`audit_retention`, resource `audit`, action `purged`,
details `retention_days` and `deleted`), even when it deleted nothing. A
failed purge is logged and retried at the next run.

Every parameter is optional and they combine with AND:

- `actor` (`device`, `system`, `claude`, `rule`, `mailbox`) and
  `actor_id` (a device id, a task code; for `mailbox`, an account id).
- `resource` (`tag`, `trusted_sender`, `device`, `pairing_code`,
  `setting`, `audit`, `account`, `mail`) and `resource_id` (a tag key, a pattern…).
- `action` (`created`, `updated`, `deleted`, `added`, `removed`,
  `paired`, `revoked`, `purged`, `reconnected`, `disconnected`,
  `classified`, `moved`, `rescued`, `locked`, `unlocked`, `muted`,
  `unmuted`, `corrected`, `phishing_flagged`, `phishing_cleared`,
  `spam_confirmed`, `spam_unconfirmed`, `left_out`, `counted_again`,
  `settled`, `unsettled`, `pruned`, `classification_abandoned`) and `account_id`.
- `since` and `until`, RFC 3339 times, both inclusive.
- `q`, a text searched in the actor and resource labels, the resource id
  and the values of the changes and details, never in their field names.
  ASCII letters match without case; `%`, `_` and `\` match themselves.
  Trimmed, at most 200 characters, else a `422`.
- `before` and `limit`, the cursor and the page size.

An unknown code, a bad date, a `limit` outside 1 to 500 or a `q` over
200 characters is a `422`
`invalid_request`. Each item has `id`, `at`, `actor` and `resource`
(`{kind, id, label}`), `account_id`, `action`, `changes`
(`{field: [before, after]}`) and `details` (`{field: value}`); the last
two are `null` when the entry has none.

```bash
curl -H "Authorization: Bearer $TOKEN" \
  "http://127.0.0.1:8000/api/v1/audit?resource=tag&action=updated&limit=20"
curl -H "Authorization: Bearer $TOKEN" \
  "http://127.0.0.1:8000/api/v1/audit?q=newsletter&before=120"
```

### Data files

The server keeps its state in one SQLite database (with its `-wal` and
`-shm` files beside it), created with mode `0600` at the first start, in
`DATA_DIR`.

### Secret key

The OAuth tokens and IMAP passwords of the connected accounts are
encrypted in the database with a 32-byte key kept in its own file,
`KEY_FILE`. Set it outside `DATA_DIR` to keep the key on another disk or
in another backup.

- The server creates the file at its first start, with mode `0600`, and
  logs that it did. It refuses to start if the file exists with another
  length, or readable by group or others.
- Back the key file up apart from the database: a copy of the database
  alone does not expose the secrets, and the two together do.
- Losing the key does not lose the mail index, but every account must be
  connected again.

## Development

The server is a Cargo workspace in `server/`. `mise install` installs the
Rust toolchain pinned in `mise.toml`, with `clippy` and `rustfmt`; the
workspace declares the same version as its `rust-version`. Raise both
together.

Run the checks as the CI does on every pull request (server format,
clippy and tests, then the client checks, defined in `mise.toml`). The
client dependencies must be installed first, and the browsers its tests
run in (Chromium, Firefox and WebKit; again after an update of Playwright).
On Linux, add `-- --with-deps` to also install the system packages they
need, which asks for administrator rights:

```bash
(cd client && npm ci && npm run browsers:install)
mise run ci
```

The hexagonal layering is enforced by the crate graph and checked by
`crates/app/tests/layering.rs`: `domain`, `ports` and `application` must
not reach an I/O crate (`tokio`, `sqlx`, `reqwest`, `axum`…), even
transitively, and may depend only on the inner workspace crates. When an
adapter brings a new I/O crate, add it to `IO_CRATES` in that test.

The API contract is `api/openapi.json`, generated from the `http-api`
crate. After any change to a route or a DTO, regenerate it in the same
commit. `mise run openapi` regenerates it, and `mise run ci` fails while
it is stale:

```bash
mise run openapi
```

### Client

The client is a SvelteKit single-page app in TypeScript in `client/`.
`mise install` installs the Node version pinned in `mise.toml`. Its API
types are generated from `api/openapi.json` into
`client/src/lib/api/schema.d.ts`; never edit that file by hand.

```bash
cd client
npm ci                # install the dependencies
npm run dev           # dev server; /api is proxied to the Rust server
npm run generate      # regenerate the API types after `mise run openapi`
```

The dev server proxies `/api` to `http://127.0.0.1:8000`; set
`API_PROXY_TARGET` to use another server. Start the server first. The
CI fails while `schema.d.ts` is stale, and checks that the built
`index.html` carries a hashed Content-Security-Policy without
`'unsafe-inline'`, whose only allowed style attribute is the one of
SvelteKit's route announcer (`npm run check:contract`, `npm run check:csp`).

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or
[MIT license](LICENSE-MIT), at your option.

Unless you explicitly state otherwise, any contribution intentionally
submitted for inclusion in this project by you, as defined in the
Apache-2.0 license, shall be dual licensed as above, without any
additional terms or conditions.

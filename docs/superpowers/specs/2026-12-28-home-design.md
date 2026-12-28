# Home

Issue: #34, first part. Style and order of the screen:
[UI style](2026-12-24-ui-style-design.md), section "Home". Filters and list:
[Unified inbox](2026-12-26-unified-inbox-design.md). This document fixes what
each number counts and how it is served. The Statistics page, the other part
of #34, gets its own document.

## Intent

Open the app and know at once whether something needs you, and whether that
answer can be trusted.

Goals:

- Each number opens the inbox on the mails it counted.
- "Nothing needs your attention" is said only when the server knows it.

Not here: one-time codes (#202), mails to reply to (#39), actions on a mail
(#40 to #43), the simulation badge (#203), statistics.

Failures to avoid: a reassuring sentence while mails wait to be sorted, a
number that its list contradicts, a phishing mail shown as something to do.

## Approaches

- **A route that counts with the filters of the list** (chosen by the
  owner). The client writes each filter once and derives both the number and
  the link from it.
- **A `/home` route that computes everything.** One request, but the
  definitions would live in the server and in the links of the client, and
  could drift apart.

For "sorted without you", the style document proposed to count the mails
*filed* automatically in the last 24 hours. Two changes, chosen by the owner:

- Count the mails *tagged*. `ARCHIVE_CATEGORIES` is empty by default and
  simulation moves nothing, so the other number would nearly always be 0.
- Count since yesterday. A sliding window changes between the display and
  the click, and the filters count in days of the device.

## What each number counts

`T` is the list of tags of the server. Spam hidden is the chip of the inbox:
it leaves out the `spam` tag and what is flagged as phishing.

| Number | Filters | Address |
| --- | --- | --- |
| Need your attention | inbox, spam hidden, unread, tag `important` | `?is=unread&tag=important` |
| To read | inbox, spam hidden, unread, tags of `T` except `important`, `notification`, `newsletter`, `promotion` and `spam` | `?is=unread&tag=…` |
| Sorted without you, total | everywhere, spam hidden, tagged, since yesterday | `?in=everywhere&is=tagged&date=2d` |
| Sorted without you, one tag | everywhere, spam hidden, that tag, since yesterday | `?in=everywhere&tag=…&date=2d` |
| Spam set aside | inbox and junk, tag `spam`, since yesterday | `?in=inbox&in=junk&tag=spam&date=2d` |
| Look like phishing | inbox, unread, flagged as phishing | `?is=phishing&is=unread` |
| Could not be sorted | inbox, spam hidden, unread, sorting failed | `?is=unread&is=sort_failed` |
| Waiting to be sorted | see below | none |
| Title of the tab | inbox, spam hidden, unread | none |

- A tag the user created counts as "to read", so that no unread mail of the
  inbox with a tag is absent from Home without a reason.
- A mail leaves "need your attention" once read. There is no limit of date:
  an old important mail left unread still counts.
- "Everywhere" leaves out the trash, the sent mails and the junk. The counts
  of the tags add up to the total; spam is apart and never in it.
- The period is that of the reception, as in the list: a mail received three
  days ago and sorted today does not count.
- A tag the mailbox already carried counts as sorted.
- A mail missing from its mailbox still counts until the server settles it,
  as in the inbox, where its row says "Missing".

### Waiting to be sorted

A mail is stored only once sorted, or once sorting it is given up. While
Claude is paused or the server catches up, the mails waiting are known only by
their number: no list can show them, so this number is not a link.

It is, for the inbox of each account, the mails found that are still not
stored: put off, over the batch, failed to download, or skipped because the
pass stopped. A mail that left the
mailbox meanwhile is not waiting. The junk and sent folders do
not count. While Claude is paused the server does not read these mails, so
some may turn out too old to be sorted.

## Server

### Filters of the list

Three parameters join `GET /api/v1/mails`. Each narrows the list.

| Parameter | When true, only the mails |
| --- | --- |
| `phishing` | flagged as phishing |
| `tagged` | with a tag: the opposite of `untagged` |
| `sort_failed` | without a tag, whose `ai_outcome` is `refused`, `truncated`, `over_budget`, `rejected` or `failed` |

- `not_asked` is not a failure: the mail was too old to be sorted.
- A mail that failed and got a tag since, from the mailbox or a resync, is no
  longer a failure.
- `ai_outcome` joins the index `mails_list`, in a new migration that builds it
  again: a mail left out by a filter must still never be read from the table.

### `GET /api/v1/mails/counts`

Takes the parameters of `GET /api/v1/mails`; `before` and `limit` change
nothing.

```json
{ "total": 22, "tags": [{ "tag": "newsletter", "count": 14 }, { "tag": null, "count": 8 }] }
```

- `tag` is `null` for the mails without a tag, an unknown one included.
- `tags` holds no zero, is sorted by count then by key, and adds up to
  `total`.
- The `WHERE` clause is built by the code that builds the list's. A test
  compares `total` with that of the list for each filter.
- Same errors as the list.

### Waiting mails

- After each pass that listed the inbox of an account, whatever ended it, the
  server records the ids of the listed mails that are not stored. They are
  stored in a table, so a restart does not make the sentence reassuring by
  mistake. A pass that could not list the inbox changes nothing.
- An id is forgotten once its mail is stored or found gone, or once a complete
  listing that reaches as far back no longer holds it: the user moved the mail.
  So does a complete listing of the whole window (first indexing, full
  resync), which starts a little later each time: what it lacks is gone, or
  too old to be indexed.
- A listing that reaches less far proves nothing. The usual listing covers two
  days: a mail that could not be downloaded leaves it, and still waits until
  the next full resync, which tries again. A plain number, taken from the last
  listing, would go back to 0 with the mail still missing.
- `GET /api/v1/sync` gets `waiting`: how many there are over the accounts,
  except those being removed.
- A change of the number publishes `sync_changed`.

## Client

### Screen

```text
! 3 mails are waiting to be sorted. Claude is paused until 14:00.
! 1 mail looks like phishing.                                   >

2 mails need your attention.
  Agence Martin                                             09:12
  The lease must be signed before Friday.
  Cabinet Verdalis                                          08:40
  Your appointment is moved to Tuesday.

8 mails to read when you want     Personal, Work, Transactions  >

Sorted without you, since yesterday                      22 mails
  14 Newsletters    5 Notifications    3 Promotions
  6 spam mails set aside                                         >
```

- `/` shows Home, first in the navigation. The redirection to `/inbox` goes.
- The five newest mails that need attention are shown, with the sender, the
  time and the summary. A row opens the mail in the inbox, with the filters of
  the number. Over five, a link opens them all.
- A line whose number is 0 is not shown, the sentence excepted.
- Every line that opens something is a link, 44 px high to the touch.

### Warnings

In this order, each only when it is true:

1. An account must be connected again, or could not be reached by its last
   sync: opens the accounts in Settings.
2. The sync is paused.
3. Mails wait to be sorted, with the end of Claude's pause when there is one.
4. Mails could not be sorted: opens them.
5. Mails look like phishing: opens them.

### Sentence

The first case that applies:

1. No account: invites to connect one, with a link to Settings.
2. The tag `important` was deleted: "Home cannot tell what needs your
   attention: the Important tag is missing." The warnings and the line of the
   mails to read still show.
3. Mails need attention: "2 mails need your attention."
4. Mails wait: "Nothing yet, but 3 mails are waiting to be sorted."
5. Mails could not be sorted: "Nothing among the sorted mails."
6. An account has never been synced: "The first sync is not finished."
7. The sync is paused, or an account must be connected again or could not be
   reached, or the numbers may be old (the last load failed, or the event
   stream has been down for 5 seconds): "Nothing among the mails received so
   far."
8. "Nothing needs your attention."

- An account "could not be reached" when its `last_error` is
  `provider_unavailable` or a code the client does not know. The other codes
  do not count: `classifier_paused` and the downloads of `mails_failed` are
  in the mails waiting, and with `locks_failed` the mails were read.
- Before a first load succeeds, neither the sentence nor a zero is shown: the
  page says it is loading or what failed. A load without an answer after 15
  seconds failed.
- Without any tag "to read", that line is left out: an empty list of tags
  would match every mail.

### Filters of the address

- `is` accepts `phishing`, `tagged` and `sort_failed`; `date` accepts `2d`,
  "Since yesterday". They get their chips and their place in the panel.
- Asking for phishing shows spam, as asking for the `spam` tag does.
- One module gives the filters of each number. `toQuery` makes the request
  and `toSearch` the link; nothing else spells them.

### Freshness

- Home loads again on `mails_changed`, `tags_changed`, `accounts_changed`,
  `sync_changed`, on reconnection, when the page is shown again, and at
  midnight. Changes are grouped for 800 ms, as in the inbox. A failure keeps
  the numbers on screen, with the error.
- The title of the tab is `(3) Home – Unified Mailbox` on every page of a
  paired browser, without the number at 0. It counts the mails the server
  knows; the number of the provider is #101.

## Differences from Mailbot

- "To handle" was `needs_reply` over 30 days, phishing included. Here it is
  the tag `important`; replies come with #39.
- The unread count came from the provider, and could differ from the list.
- Mailbot said nothing of the mails waiting to be sorted.

## Tests

- Server: each filter, alone and with others; the counts against the list;
  the plan of the queries, which must read only the index; `waiting` after
  each way a mail can stay out, after the next clean pass and after a restart.
- Client: the filters of each number; each case of the sentence and of the
  warnings, by priority; the refresh.
- End to end, in the three browsers: each number is clicked and the list
  shows as many mails. The fake server honours the location, the period and
  the new filters, which it ignores today.
- By hand, on the real server with the test Gmail and Outlook accounts.

## Order of work

1. Server: this document, the filters, the counts, the waiting mails.
2. Client: Home, the filters, the title of the tab. Screenshots, phone and
   computer, light and dark, are shown to the owner before the pull request.
3. Statistics, with its own document, and the link to it at the end of Home.

Each updates the API contract, `client/README.md` and the README it touches.

## Calls made by the author

Not discussed one by one, and open to change: the wording and the order of
the sentence and the warnings, storing `waiting`, publishing it with
`sync_changed`, the refresh at midnight, and what happens without the tag
`important`, and keeping the ids of the mails waiting rather than a number.

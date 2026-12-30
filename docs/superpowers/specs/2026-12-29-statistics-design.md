# Statistics

Issue: #34, last part. Style: [UI style](2026-12-24-ui-style-design.md).
What the numbers of Home count, and the counts route:
[Home](2026-12-28-home-design.md).

## Intent

Look back at what arrived, what was sorted and what it cost. Home says what
to do now; this page is read once in a while, and asks for nothing.

Goals:

- Each number of mails opens the inbox on the mails it counted.
- A number here never contradicts the same number on Home.
- What is unknown is said to be unknown, never shown as 0.

Waiting for other issues: "archive all" of a sender (#40), leaving mails out
of the statistics (#43 by hand, #44 by a rule; see below), "create rule" and
the share sorted by rules (#44, #45), "unsubscribe" (#231), the counters of
the provider (#101).

## Approaches

- **The counts route of Home, called once per number** (proposed). The
  client asks `GET /mails/counts` for each day and each account. The number
  and its link come from the same filters, and the days are those of the
  device, clock changes included. About fifteen small requests.
- **A `/statistics` route that computes everything.** One request, but a
  second definition of each number, and the server must be told the time
  zone.

For the chart, three forms:

- **Stacked columns, and a list that follows the chosen day** (proposed, and
  built first; replaced in #253, see below).
- **Stacked columns with a legend and a tooltip.** The colours of the tags
  are too close to tell eight of them apart (blue and teal, orange and
  green for a colour-blind reader), users can change them, and a tooltip
  does not exist on a phone.
- **A grid of tags by days.** Exact, but its cells are too narrow to touch on
  a phone.

Changed in #253: the stacked columns did not show how the mails are shared
between the tags. Eight colours are too close to each other, and only the
lowest segment starts from a common line. The owner chose **a bar per tag**,
with one gray column per day above to show the volume and choose the day.
Considered with it: a colour for the Important tag alone, the grid of tags by
days (read cell by cell, small on a phone), one strip cut in proportions (its
colours must be matched with the list, small tags vanish) and a ring (close
parts are hard to compare).

## What each number counts

"Everywhere" leaves out the trash, the sent mails and the junk. Periods are
whole days of the device, by date of reception, today included.

| Number | Filters | Address |
| --- | --- | --- |
| Received, one day | everywhere, spam hidden, that day | `?in=everywhere&from=D&to=D` |
| Received, 7 days | everywhere, spam hidden, 7 days | `?in=everywhere&date=7d` |
| One tag, a day or 7 days | the same, with the tag or `untagged` | `…&tag=…` or `…&untagged=1` |
| Unread, one account | inbox, spam hidden, unread, that account | `?is=unread&account=…` |
| Sorted without you | everywhere, spam hidden, tagged, 30 days | `?in=everywhere&is=tagged&date=30d` |
| Spam set aside | inbox and junk, tag `spam`, 7 days | `?in=inbox&in=junk&tag=spam&date=7d` |
| Look like phishing | inbox and junk, flagged as phishing, 7 days | `?in=inbox&in=junk&is=phishing&date=7d` |
| One sender | everywhere, spam hidden, that address, 30 days | `?in=everywhere&sender=…&date=30d` |

- The unread mails of the accounts add up to the number in the title of the
  tab.
- A mail can be both spam and phishing: the two numbers are not added.
- The 7-day total is the sum of the seven days, from the same answers. A mail
  dated after today is in the list and not in the sum: accepted.
- The mails of a removed account leave the statistics with it.

### Mails left out of the statistics

In Mailbot, a rule ("hide from stats") or the user can leave a mail out of
the statistics. Nothing can mark a mail so yet: the first of #43 and #44 to
be done adds the mark, and follows this:

- As in Mailbot, a mail left out is missing from the received mails (the
  chart, its tags and its total) and from the top senders. It still counts as
  unread, sorted, spam or phishing.
- A switch on the page includes these mails again. It is remembered on the
  device.
- The mark becomes a filter of the list, with its chip, so that these numbers
  still open exactly the mails they counted.
- Home does not change: a mail left out can still need attention.

## Server

### `GET /api/v1/mails/senders`

Takes the parameters of `GET /api/v1/mails`; `limit` is how many senders (the
page asks for ten), and `before` changes nothing.

```json
{ "senders": [{ "address": "news@example.com", "name": "Example News", "count": 41 }] }
```

- Grouped by address, without regard to case. Mails without a sender are left
  out.
- Sorted by count, then by address.
- `name` is that of the newest mail counted, `null` when it has none.
- Same errors as the list.

### `sender` in the list

`GET /mails` and `GET /mails/counts` take `sender`, one exact address,
without regard to case. It narrows the list. `sender` joins the index
`mails_list` in a new migration, so that no filter reads the table.
Addresses in a query string are never written to the logs.

### `GET /api/v1/classifier/status`

Three fields are added:

```json
{
  "engine": "claude_code",
  "model": "claude-haiku-5-5",
  "usage": {
    "observed_at": "2026-12-29T09:12:00Z",
    "windows": [
      { "window": "five_hour", "utilization": 0.13, "resets_at": "2026-12-29T11:30:00Z" },
      { "window": "seven_day", "utilization": 0.71, "resets_at": "2027-01-02T08:00:00Z" }
    ]
  }
}
```

- `engine` is `api` or `claude_code`; `model` is the configured one.
- `usage` is `null` with the API, and until a mail is sorted after a start:
  it is kept in memory only.
- The Claude Code adapter reads it from the `rate_limit_event` lines it
  already receives (`unifiedWindows`, or the older single window). No call is
  made to learn it. A line that cannot be read changes nothing and never
  fails the sorting of the mail.
- A window whose reset has passed is left out; without any window left,
  `usage` is `null`.
- `usage` is what the last run that told it said: periods from different runs
  are never mixed under one date.
- Windows other than `five_hour` and `seven_day` are ignored.

## Client

### Screen

```text
< Home
Statistics

Received, last 7 days                                    148 mails
   ▂     ▅     ▇     ▃     ▆     ▁     ▄
  Wed   Thu   Fri   Sat   Sun   Mon   Today
  Newsletters    41 %   61  >
  ==========================
  Notifications  27 %   40  >
  =================
  Not sorted      2 %    3  >
  =

Unread                        Set aside, last 7 days
  a@example.com   12  >         31 spam mails              >
  b@example.com    0            2 look like phishing       >

Sorted without you            Top senders, last 30 days
  612 mails, 30 days  >         Example News          41   >
                                Example Shop          22   >

Claude
  Claude Haiku 5.5, with a Claude Code subscription
  5-hour limit   13 %   resets at 12:30
  Weekly limit   71 %   resets on Saturday
```

- `/statistics`, reached by a link at the end of Home. Not in the navigation,
  which keeps three entries; Home stays the current one there.
- One column on a phone, two on a computer.
- A number at 0 is shown, without a link.

### Chart

- One column per day, in one gray: it shows how many mails came, not which.
- A column is a button. Choosing a day makes the list below show that day,
  and its total opens the mails of the day; choosing it again returns to the
  seven days. Works the same with a finger, a mouse and a keyboard.
- Under the columns, a row per tag of the day chosen, or of the seven, most
  mails first and "Not sorted" last: its name, its part of the total in
  percent, its number, then a bar in the colour of the tag, "Not sorted" and
  deleted tags in gray. The longest bar takes the whole width. A tag no longer
  known shows its key.
- The part is rounded, "< 1 %" at the least, and 100 % only when there is no
  other tag.
- Each button says its day and its total to a screen reader.
- The scale starts at 0. Without any mail: "No mail received in the last 7
  days." and no chart.
- Plain HTML and CSS, no library.

### Claude

- With the API: the model, what was spent this month in dollars, and the
  budget when there is one. The month is that of the server, in UTC, and is
  named. Under one dollar, three decimals, and "< $0.001" below that. A share
  is rounded down: 100 % is said once it is reached.
- With Claude Code: the model and a bar per window. Without usage: "Usage is
  known after the next sorted mail." Money spent through the API earlier in
  the month is still shown when there is some.
- The end of the pause, when Claude is paused.

### Freshness

As on Home: again on `mails_changed`, `tags_changed`, `accounts_changed`,
`sync_changed` and `classifier_budget` (a pause of Claude stores no mail), on
reconnection, when the page is shown again and at midnight, grouped for
800 ms. A failure keeps the numbers, with the error. Before a first load, no
zero is shown.

### Sender in the inbox

`sender` in the address gives a chip with the address, which can be removed.
The panel gets no field for it: that is search (#38).

## Differences from Mailbot

- The unread count and the junk to review: as decided for Home.
- Mailbot counted what was first read in the inbox, spam included. Here spam
  is apart, as on Home.
- "Sorted" was by date of sorting, over 30 times 24 hours. Here it is by
  reception, as the list can show it.
- The cost was that of 30 days, at the price of the current model. Here it is
  the real spend of the calendar month, in dollars only, without an average
  per mail.
- Usage was known only near a limit. It is now read on each sorted mail.

## Tests

- Server: `senders` against the list for each filter, ties, names, case,
  removed accounts, the plan of the queries; `sender` with the list and the
  counts; the usage from recorded, invented streams of both shapes, broken
  lines, a reset in the past, the API engine.
- Client: the filters of each number, days across both clock changes, the
  chosen day, each state of the Claude section, the refresh.
- End to end, in the three browsers: each number is clicked and the list
  shows as many mails; keyboard; narrow window; 200 % text.
- By hand, on the real server with the test Gmail and Outlook accounts.

## Order of work

One pull request, server first, then client. It closes #34. Screenshots,
phone and computer, light and dark, are shown to the owner before it opens.

## Calls made by the author

Open to change: ten senders, spam left out of the chart, no entry in the
navigation, no average cost per mail, and the wording.

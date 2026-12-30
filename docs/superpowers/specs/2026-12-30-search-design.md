# Search with operators

Issue: #38. Completes "Inbox, search and filters" of the
[UI style](2026-12-24-ui-style-design.md) and builds on the
[unified inbox](2026-12-26-unified-inbox-design.md).

## Intent

Find a mail again from what one remembers of it: a word, a sender, a period.

Goals:

- One field. What is typed becomes chips, the same as those of the Filters
  panel: the chips always explain the list.
- Accents and case never matter.
- What is not understood is said, never searched silently as something else.
- The list, its counts and its senders agree on the new filters.

Not here:

- `snoozed` (#246): recognized, and answered
  "not available yet";
- the operator for an organisation (#267), the highlighted excerpt (#268);
- excluding (`-from:`), exact phrases, suggestions, saved searches, searching
  the recipients. Mailbot has none of them.

Two pull requests: the server, then the screens.

## Approaches

Where the operators are read:

- **In the client** (chosen). The server takes plain parameters. The chips are
  the only state of the filters, and the client knows the time zone, the
  language and the names of the default tags.
- **In the server**, as in Mailbot. It would need the zone and the language,
  and would have to send the chips back.

How a sender is searched:

- **By the start of words, in the full-text index** (chosen). Accents are
  ignored and the index is used. `zon` no longer finds `amazon`.
- **Any part of the address or name**, as in Mailbot. It reads every mail and
  does not ignore accents.

## Server

### Parameters

On `GET /mails`, `/mails/counts` and `/mails/senders`:

| Parameter | Meaning | Repeated |
| --- | --- | --- |
| `text` | every word is in the subject, sender, body or summary | narrows (and) |
| `from` | every word is in the sender's name or address | widens (or) |

- `sender`, one exact address, stays for the links of the statistics. It
  belongs to the same group as `from`: a mail matches one or the other.
- They narrow the other filters, and never change the places searched.
- The order stays by date, newest first.

422 `invalid_request` for a value without a letter or a digit, or longer than
200 characters, and for more than 10 values of one parameter.

### Words

- A value is cut at spaces and control characters. A piece without a letter or
  a digit is dropped: in FTS5 it would match nothing.
- A word matches the start of a word of the mail: `fact` finds `facture`.
- The words may be in any order, each in a different column.
- A piece with punctuation inside is searched as words that follow each other:
  `d'août`, `jean.dupont@agency.example`.
- Every piece is quoted for FTS5: `OR`, `NEAR`, `*`, `"` and `:` have no
  meaning.

### Where it lives

- `domain`: `SearchText`, a checked value and its words.
- `ports`: `MailListQuery.text` and `.from`, both `Vec<SearchText>`.
- `sqlite`: `push_filters` adds
  `id IN (SELECT rowid FROM mails_fts WHERE mails_fts MATCH ?)`, for the three
  queries at once. The list is still filtered in `mails_list` alone.
- No migration: `mails_fts` exists and its triggers keep it up to date, the
  summary included.

Measured on 50,000 invented mails of 300 words: about 50 ms for a word, 300 ms
for a single letter. No prefix index for now.

## What is typed

Enter applies the whole line: all of it, or nothing and an error.

### Grammar

- An operator is a known name followed by `:`, at the start of the line or
  after a space. Case and accents of the name do not matter.
- Its value runs to the next space, or is quoted. `"`, `“ ”`, `„ “` and `« »`
  are all accepted: phones replace the straight ones. A quote left open runs
  to the end of the line.
- French and English names always work, whatever the language of the screens.
- An unknown name is text: `http://…`, `rdv:demain`.
- All the words that are left make one text chip. Quotes in them are ignored.

### Operators

| Names | Value | Chip |
| --- | --- | --- |
| `de`, `expéditeur`, `from` | text | sender |
| `étiquette`, `tag`, `label` | the name of a tag or its key; `aucune`, `aucun`, `none` | tag, or no tag |
| `compte`, `account` | a part of the address of an account | each account that matches |
| `dossier`, `dans`, `folder`, `in` | a place, or the path of a folder | place, or folder |
| `est`, `is` | a state | state |
| `après`, `depuis`, `after` | a day, included | date |
| `avant`, `before` | a day, excluded | date |

**Tags.** The name on screen, or the name of a default tag in either language
while the user has not renamed it. A tag that the user named "none" is chosen
in the panel.

**Places.**

| Place | Values |
| --- | --- |
| Inbox | `réception`, `inbox` |
| Archive | `archives`, `archive` |
| Junk | `indésirables`, `indésirable`, `junk`, `spam` |
| Sent | `envoyés`, `sent` |
| Trash | `corbeille`, `trash` |
| Everywhere | `partout`, `tout`, `tous`, `everywhere`, `all` |

Any other value is the whole path of a folder (`Factures/EDF`), in every
account that has it, subfolders included. A folder named like a place is
chosen in the panel.

**States.** Hyphens, underscores and spaces do not matter.

| State | Values |
| --- | --- |
| Unread | `non-lu`, `non-lus`, `unread` |
| Locked | `verrouillé`, `verrouillés`, `locked` |
| Muted | `en-sourdine`, `sourdine`, `ignoré`, `ignorée`, `ignorées`, `muted` |
| Missing | `absent`, `absents`, `introuvable`, `introuvables`, `disparu`, `missing`, `gone` |
| Phishing | `hameçonnage`, `phishing` |
| Sorted | `trié`, `triés`, `sorted` |
| Could not be sorted | `tri-échoué`, `sort-failed` |
| To reply | `à-répondre`, `répondre`, `to-reply` |
| Waiting for a reply; everywhere, unless a place is typed | `en-attente`, `attente`, `waiting` |
| Not available yet | `reporté`, `reportés`, `rappel`, `snoozed` |

**Days.** `2026-01-05`, `05/01/2026`, `05/01/26`, `05/01`; the day always comes
first, in English too. Two digits are a year from 2000. Without a year, it is
the last such day, today included. Days are those of the device.
`avant:05/01` gives the chip "until 4 January", the last day included.

### Several operators

- They add to the chips already there: tags, accounts, folders and senders
  widen, the rest narrows. A chip already there is not added twice.
- Twice the same date operator in a line: the last one counts.
- A new bound replaces the same one and keeps the other, unless no day would be
  left between them: the older bound goes. It also replaces a relative period
  ("7 days"). Two bounds of one line with no day between them are an error.

### Where it searches

- The first text or sender chip turns Inbox, when it is alone, into
  "Everywhere", unless the line has a `dossier:`: `dossier:réception facture`
  keeps Inbox. Once there is such a chip, an Inbox chosen again stays.
- Other operators do not change the scope: `est:non-lu` keeps Inbox, as a click
  in the panel does.
- `dossier:` replaces Inbox when it is alone, and otherwise adds to the places.
  In the panel, a click always adds: Inbox is unchecked right beside it.
- `dossier:partout` removes every place and folder, whatever else the line says.
- "Everywhere" leaves out the trash, the sent mails and the junk. "Spam
  hidden" stays until it is removed, or spam is asked for.

### Errors

Under the field; the typed line stays, and the list does not change. The
message goes at the next change of the line.

| Case | Message names |
| --- | --- |
| No value (`de:`, `de: amazon`) | the operator, and that the value follows without a space |
| Unknown state, tag, account or folder | the value |
| Not a day (`avant:hier`) | the value, and the formats |
| Two dates with no day between | both operators |
| State of #246 | the value, "not available yet" |
| `-` before an operator | that excluding is not possible |
| Text or `de:` without a letter or digit, over 200 characters, or an 11th chip of its kind | the limit |
| Tags, accounts or folders not loaded | what is missing, and to try again |

## Screens

```text
Inbox  1,204 mails                 [Filters] [Select]
[ Search (from:, tag:, before:…)                  ? ]
(Everywhere) (Spam hidden x) (From agency x) ("invoice" x)
```

- **Field.** On its own line, between the title and the chips. On a phone it is
  above the title and leaves with the first mails: what stays in sight must stay
  small. It stays while selecting, so that the rows do not move. A component of
  `client/src/lib/ui`, with a label for screen readers.
- **Enter** adds the chips and empties the field. The focus stays in it, except
  on a touch screen, where the keyboard closes to show the results.
- **Help.** The "?" in the field opens the list of operators, in the language
  of the screens, with an example of each. It works without a keyboard.
- **`/`** puts the focus in the field, from the list or the open mail. Not
  with Ctrl, Alt or Meta, while typing, in a dialog, while selecting, or when
  the list is not on screen. Added to the `?` list.
- **Escape** empties the field; when it is empty, it goes back to the list.
- **Chips.** The text between quotation marks; "From agency" for a sender. Both
  can be removed.
- **Address.** `q` for a text and `by` for a sender, both repeated: `from` is
  already a date. What the server would refuse is ignored, as for the others.
- Back undoes a search, as any filter.
- Phone: "?" is an icon button like the others, 44 px to the touch, and the
  text of the field is large enough for iOS not to zoom.

## Differences with Mailbot

| Case | Mailbot | Here |
| --- | --- | --- |
| Search | while typing | on Enter |
| `de:zon` | finds Amazon | finds nothing |
| `de:helene` | does not find Hélène | finds it |
| Several `de:` | the last one | any of them |
| Bad date or state | searched as text | error |
| Unknown tag | empty list | error |
| Unknown folder | empty list | error |
| `-de:x` | same as `de:x` | error |
| `d'août` | `d` and `août` anywhere | the two in a row |
| `29/02` | refused | the last 29 February |
| Day | of the server | of the device |
| No folder chosen | junk included | junk left out |
| `dossier:tout` | trash and sent included | without them |
| `est:introuvable`, `est:ignoré` | searched in every folder | scope unchanged |
| `dossier:ailleurs`, `dossier:autre` | any user folder | the path of a folder |
| `étiquette:sans-ia` | the mails without a tag | error: `aucune` finds them |
| New summary | not searchable | searchable |

## Known limits

- Many different single letters in one search (`a b c d…`) take seconds on a
  large mailbox: each one reads most of the index. A repeated word is read once.
- Bodies are stored up to 50,000 characters: a word further is not found.
- A language written without spaces is searched by the start of a run of
  characters.

## Tests

- **Domain:** words, control characters, no letter or digit, 200 and 201
  characters.
- **SQLite:** accents, case, start of a word, each column, words in different
  columns, punctuation, FTS5 syntax as plain words; two `text`, two `from`,
  `from` with `sender`; `from` not found in the body; a new summary found; the
  largest accepted query. Both filters join the tests of agreement between
  list, counts and senders, and of the query plan.
- **HTTP:** both reach the three routes, repeated; each 422; the contract.
- **Client, parser:** Mailbot's cases, with their differences; each row of the
  tables above; quotes; dates around a new year and a 29 February; merging
  with chips; scope; each error.
- **Client, filters:** the address both ways, the query, the chips.
- **Client, components:** Enter, error, `/` and its exceptions, Escape, help,
  selecting.
- **End to end**, three browsers, phone and computer: search, remove the chip,
  Back. The fake server learns `text` and `from`.
- **Real accounts** (Gmail and Outlook test mailboxes, invented mails only, on
  copies of the data): a word, an accent, a sender, a date, a folder.

## Documentation

README: the parameters. Client README: the field, the operators, `/`.

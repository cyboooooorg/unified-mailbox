# Label listing limits

Issue #156, the two known limits of the label listing stated in the
label sync spec (`2026-12-17-label-sync-design.md`, #33). It changes how
the label check (#131) and the label sync read the `Mailbot/<tag>`
labels a mailbox carries. The writes stay as the batched label writes
spec left them (`2026-12-17-label-batch-modify-design.md`, #122).

Branch `fix/label-listing-limits`. Closes #156.

## Intent

The label sync writes labels over the whole index, so two limits of
`MailProvider::tagged()` now matter:

- It reports one live label per mail. A mail carrying its category's
  label and another live one reads either way, depending on label name
  order: the extra label is removed or left by chance.
- Gmail cuts each label's listing at 100,000 mails (`LABEL_LIMIT`).
  One cut label makes the whole listing partial, every mail absent from
  it reads as `Unknown` and is left, and only a warning log says so.

The sync should leave each mail with exactly its category's label, and
a partial pass should be visible in the job's result.

## Goals

- `tagged()` reports every tool label a mail carries.
- With the label sync, a classified mail carrying several live labels
  is rewritten to its category's label, which removes the others.
- The Gmail listing pages past 100,000 mails per label, bounded only by
  a global guard of 1,000,000 listed ids per listing.
- A listing cut by that guard shows in the job counters
  (`label_listing_cut`), not only in a log.

## Non-goals

- #158 (a replayed failure counted twice, ids ignored by `batchModify`):
  it concerns counting writes, not reading labels; it stays a separate
  issue. The cleaning writes go through the same buffer and will follow
  its fix.
- No new port method and no new Gmail call to remove labels:
  `set_tag` and `set_tag_many` already remove every other tool label.
- Outlook and IMAP: no provider yet (#27, #28). The port's contract
  changes; their adapters follow it when they come.
- No rate limiting of the listing: the Gmail adapter's retry on 429
  stays the only throttle.
- No new route, DTO or SSE event.

## Anti-goals

- A label removed from a mail without the label sync: the plain check
  respects what the user put on a mail.
- Choosing one of several live labels for an unclassified mail by name
  order (adopting a tag the user did not mean as the category).
- An unbounded listing: server memory stays bounded whatever the
  mailbox size.
- A silent partial pass.
- A cleaning write that skips the guards of the batched writes, or a
  stored cursor that passes an unsettled write (rules of #122 hold:
  per-tag buffer, settled cursor, `label_walked` replay).

## Mailbot's behavior (reference)

From `legacy-reader`, Mailbot at `~/Developer/Cyboooooorg/mailbot`:

- `claude_labels(keys) -> {id: key}` (`app/providers/gmail.py:137-146`,
  `app/providers/outlook.py:243-251`) lists per label and keeps one key
  per mail; the current `Mailbot/` prefix overwrites the legacy
  `Claude/` one.
- Writing a label removes every other tool label (`gmail.py:333-351`,
  "Une seule étiquette à la fois, comme sur Outlook";
  `outlook.py:522-528`). Tests: `tests/test_relabel.py:75-86`, `:146-175`.
- Gmail `_list_ids` (`gmail.py:79-95`) stops at 100,000 ids per label
  with no sign it stopped (`claude_labels`, `locked_ids`, the legacy
  rename). No test covers it. Outlook pages to the end (`_paged`,
  `outlook.py:308`).
- No cleaning of extra labels on a mail whose read key already matches.

## Approaches

Several live labels:

1. **Report every label, treat several as a disagreement in sync**
   (chosen). `tagged()` returns all tool keys per mail; `box_tag` gains a
   `Several` case; the sync rewrites the category's label, which cleans
   the rest through the existing write path. Unclassified mails adopt
   nothing.
2. Keep one key per mail, chosen deterministically. Simplest, but the
   extra labels stay: the problem #156 states.
3. A dedicated "remove extra labels" write (new port method). Redundant:
   every tag write already removes the others.

Cleaning scope:

1. **Only with the label sync** (chosen). The plain check never
   overrides a label that disagrees with the index; turning the sync on
   is how the user hands labels over to the tool.
2. Also in the plain check when the category is among the labels. Loses
   nothing in the index, but may erase a label the user put on purpose.

The cut:

1. **Page to the end, with a global guard and a counter** (chosen).
   Removes the per-label cap; a guard of 1,000,000 ids per listing
   bounds memory (about 250 MB at peak); hitting it sets
   `label_listing_cut`.
2. Keep 100,000 per label and add the counter. No cost change, but large
   mailboxes stay partially synced on every pass.
3. Page with no bound at all. Simplest, unbounded memory.

## Decisions

### Kept from Mailbot

- A tag write leaves exactly one tool label on the mail (already so:
  `set_tag`, `set_tag_many`).
- The lock label is not a tag and is never removed by a tag write.

### Changed from Mailbot

- Every tool label of a mail is read (Mailbot: one per mail, the last
  listed).
- Without the label sync, an unclassified mail carrying several live
  labels is left (not adopted, classified or counted); Mailbot adopted
  the one label it read.
- With the label sync, a mail carrying several live labels is rewritten
  to its category's label even when that label is among them.
- The Gmail listing is not cut per label; a global guard of 1,000,000
  ids replaces the silent 100,000 cut, and a cut shows in the job
  counters.

### Dropped

- Nothing.

## Design

### `ports`

`Tagged` (`ports/src/mail_provider.rs:86-95`) becomes:

```rust
pub struct Tagged {
    /// Each listed mail once, with every tool tag key it carries, live
    /// or not, in no particular order.
    pub items: Vec<(ProviderMailId, Vec<String>)>,
    pub complete: bool,
}
```

`tagged()` drops its `keys` parameter: its only use was preferring a
live key when a mail carried several, and the caller now gets them all
and filters with the live tags (`box_tag`). Its doc states:

- every tool tag the mail carries, wherever the mail is;
- a provider may guard the listing's size (Gmail: 1,000,000 ids); a
  guarded listing is returned as far as it goes, with `complete` false.

### `domain`

`BoxTag` gains a variant:

```rust
/// The mail carries several live tags, sorted by key, without
/// duplicates (case-insensitive).
Several(Vec<TagKey>),
```

`box_tag(carried: &[String], live: &[Tag], complete: bool) -> BoxTag`:
each carried key is trimmed and matched case-insensitively against the
live keys; matches are deduplicated. Zero matches: `Untagged` when
`complete`, else `Unknown` (as today). One: `Tagged`. Two or more:
`Several`, whether the listing is complete or not.

On a cut listing a mail's labels may be partly read: a label after the
guard is not read at all. A mail read with one live label may carry
another one. Its steps stay today's (a `Tagged` mail with no category is
adopted, a disagreeing one is replaced with the sync): the guard is far
above a personal mailbox, and the cut shows in `label_listing_cut`. A
mail read as `Several` is rewritten to its category with the sync, which
is right whatever labels were not read. (Builder check: accepted risk,
my call.)

`label_check_step` with `BoxTag::Several(keys)`:

| Category | `scope.sync` | Step |
|---|---|---|
| `Tag(key)` | true | `Replace(key)`, even when `key` is among `keys` |
| `Tag(_)` | false | `Nothing` |
| `None` | true | as `Untagged, None`: `Nothing` outside the window, `Classify` when `classify` and not remembered, else `Unclassified` |
| `None` | false | `Nothing` |
| `Unknown` | either | `Nothing` |

Every row with `Tagged`, `Untagged` or `Unknown` keeps today's step.

`Classify` in sync labels the mail with a single `set_tag` after the
classifier answers (today's `label` path), which removes the other
labels. A rejection is remembered as for an untagged mail; the labels
stay until the classifier answers.

### `gmail`

- `LABEL_LIMIT` (100,000 per label) is removed. A new
  `LISTING_LIMIT: usize = 1_000_000` bounds the ids one listing reads.
- `ids_of_label(label_id, limit)` takes the limit it may read.
  `tagged()` walks `tag_labels()` and passes each label the budget left
  (`LISTING_LIMIT` minus the ids already read across labels, duplicates
  included). `complete` is false when a label's listing stopped at its
  budget with a next page left (`list_ids` reports it), or when the
  budget is spent with labels still unread (their size is unknown). A
  listing that reads exactly 1,000,000 ids on its last label, with no
  next page, is complete.
- `tagged()` builds one entry per mail id with every key read for it.
- `locked_ids()` reads the lock label with `LISTING_LIMIT` too (it
  shared `LABEL_LIMIT`).
- The `gmail_label_listing_cut` warning stays, with `limit =
  LISTING_LIMIT`, and no ids.

### `application`: the label check

- `Run::start` calls `tagged()` without keys and stores
  `carried: HashMap<ProviderMailId, Vec<String>>` with `complete`.
- When `complete` is false, `counts.label_listing_cut = true`.
- `walk` passes `carried.get(id).map_or(&[][..], Vec::as_slice)` to
  `box_tag`.
- `Replace` from `Several` goes through `relabel` like any `Replace`:
  same per-tag buffer, guards at flush (`writable`), counted
  `relabeled`, toward the cap of 5,000, replayed under `label_walked`
  like any `Relabel` or `Replace`. Cleaning shares the cap on purpose:
  mails with several live labels are rare, and the next pass resumes
  where the cap stopped.

### Job counters and API

- `LabelCounts` gains `label_listing_cut: bool`, set by `Run::start`.
- `resync_all::count()` adds it to the job's counters under
  `label_listing_cut`, as `u64::from(..)` like `inventory_cut`: a full
  pass runs the label check once per account, but a run can take several
  passes (a cap continues at the next round, listing again). Since #161
  the job counts an account once, whatever the number of its cut
  passes (`ResyncJob.listing_cut`): the value is the number of accounts
  whose listing was cut during the job.
- The counter docs in `http/src/jobs.rs` and `http/src/sync.rs` list it;
  `api/openapi.json` and the client's generated types are regenerated
  (text only, no schema change: counters are a string-keyed map).
- The end-of-pass log `sync: labels checked` carries the new counter.

### Fakes and wrappers

- The fake provider (`application/src/testing.rs`) can give a mail
  several tags (for example a helper adding an extra tag to a mail);
  `tagged()` reports them all. `set_tag` and `set_tag_many` leave the
  mail with exactly the written tag, as Gmail does.
- `cut_tagged` keeps its meaning (one-shot `complete = false`).
- Wrappers follow the new signature: `app/src/loops_e2e.rs`,
  `app/src/sync.rs`, `application/src/sync/account.rs`,
  `application/src/testing.rs`.

## Bounds and quota

Gmail costs: `messages.list` 5 units per page of 500 ids. Per-user limit:
6,000 units a minute (#132).

- Up to 100,000 mails per label: no change, about 1,000 units per
  100,000 labelled mails.
- Past it: 5 units per 500 ids, about 10,000 units for the guard of
  1,000,000 ids. The pages are read one after another, a few per second
  at most, so the listing stays near 1,500 units a minute, under the
  limit.
- Writes: unchanged, at most 5,000 per pass (cleaning included), about
  250 units with `batchModify`.
- Memory: about 250 MB at peak at the guard: each id is held twice, a
  key `String` per mail, and two maps are alive in `Run::start`. Still
  bounded. Lowered to about 110 MB by
  `2026-12-18-label-listing-memory-design.md` (#160).
- The cost that grows is time: about 200 calls per 100,000 listed ids on
  every pass.

The label sync spec's quota paragraph still uses 15,000 units a minute;
it is corrected to 6,000, and its two "Known limit" paragraphs point to
this spec.

## Tests

Expected behavior comes from Mailbot (one tool label after a write),
#156 and the decisions above.

- `domain`:
  - `box_tag`: two live labels give `Several`, sorted, whatever the
    input order; a live and a deleted label give `Tagged`; the same key
    in two cases gives `Tagged`; several on a cut listing stay
    `Several`; no live label keeps today's `Untagged` / `Unknown`.
  - `label_check_step`: every row of the `Several` table, including
    `Replace` when the category is among the keys.
- `gmail` (`adapters/gmail/tests/read.rs`):
  - a mail under two labels is reported once with both keys, in both
    label name orders;
  - a label past 100,000 ids is read to the end, `complete` true;
  - the guard: a listing past `LISTING_LIMIT` stops there, `complete`
    false, labels after it not read, `gmail_label_listing_cut` logged;
  - the boundary: exactly `LISTING_LIMIT` ids on the last label with no
    next page is complete; the budget spent with a label left unread is
    cut;
  - `locked_ids` past 100,000 reads on, and stops at the guard.
  Today's cut tests (`tagged_reports_a_cut_label`,
  `locked_ids_cut_at_the_cap_is_logged`) move to the new guard.
- `application` (label check):
  - with sync, a classified mail carrying its category's label and
    another live one is written once with its category (`set_tag_many`),
    counted `relabeled`; the extra label is gone in the fake; same in
    the other label order;
  - with sync, a classified mail carrying two other live labels is
    replaced the same way;
  - without sync, such mails are not written and nothing is counted;
  - with sync, an unclassified mail with several live labels in the
    window is classified and labeled once; outside the window, left;
    nothing is adopted in either mode;
  - a cut listing sets `label_listing_cut` and the job counter counts
    one per account and job (#161); a complete one leaves it at 0;
  - replay: a `Several` row under `label_walked` is replayed (its
    `Replace` kept) and not counted twice.

## Documentation

- `README.md`: the label sync and label check paragraphs (several labels
  cleaned with the sync, the listing guard, the new counter).
- `server/crates/adapters/gmail/README.md`: the listing paragraph
  (`:90`, 100,000 per label becomes 1,000,000 per listing) and the quota
  lines.
- Doc comments: `MailProvider::tagged`, `Tagged`, `BoxTag`, `box_tag`,
  `label_check_step`, `LabelCounts`, `LISTING_LIMIT`.
- Specs: the label sync spec's "Known limit" paragraphs and its quota
  figure; the lock mirror spec keeps its history (it states the cap at
  its time).
- API: the counter descriptions, regenerated into `api/openapi.json`.

## Left to other issues

- #158: counting replayed failures once, ids ignored by `batchModify`.
- Outlook (#27) and IMAP (#28) implementations of `tagged()`.

## Left to the builder

- The fake's API for a mail with several tags (a field or a helper), as
  long as existing tests keep their single-tag setup.
- How `tagged()` in Gmail builds the per-mail entries (a map from id to
  index, as today, is enough).
- Whether `ids_of_label` returns the ids read or appends to a caller's
  buffer.

# Label listing memory

Issue #160, a review remark left for later by the label listing limits
spec (`2026-12-17-label-listing-limits-design.md`, #156). It changes the
shape of `MailProvider::tagged()` and how the label check reads it. The
guard, the cut and the label check's decisions stay as that spec left
them.

Branch `perf/label-listing-memory`. Closes #160.

## Intent

At the guard of 1,000,000 listed ids, the label listing peaks at about
250 MB:

- The Gmail `tagged()` holds a label's whole id `Vec<String>` before
  it reads it, an index map `HashMap<String, usize>` (one copy of each
  id) and the result `Vec<(ProviderMailId, Vec<String>)>` (a second
  copy, plus a `Vec` and a key `String` per mail).
- `Run::start` then collects that `Vec` into a
  `HashMap<ProviderMailId, Vec<String>>` (`run.carried`) while the `Vec`
  is still alive: about 2^21 buckets of 49 bytes, about 100 MB, on top
  of about 150 MB.

The walk only looks a row's id up in that map and passes its keys to
`box_tag`. Nothing iterates it or removes from it. The peak can be
lowered without moving the guard.

## Goals

- The peak of the listing at the guard falls to about 110 MB or less:
  one copy of each id, no per-mail `Vec` or key `String`, no second map.
- A test measures the peak without the network, and fails on today's
  code.
- The port's contract says what the Outlook and IMAP adapters (#27,
  #28) must return.

## Non-goals

- Lowering the guard: `LISTING_LIMIT` stays 1,000,000 ids per listing.
- Streaming the listing into the walk. The walk reads the index in local
  id order and Gmail lists by label in its own order: joining them
  without a lookup structure needs the listing on disk (a temporary
  SQLite table behind a new port). Too heavy for a peak that a personal
  mailbox never reaches.
- `locked_ids` and `LockedIds`: one `Vec<ProviderMailId>`, already a
  single copy of each id (about 40 MB at the guard).
- Interning ids or storing Gmail ids as integers: provider-specific, and
  `ProviderMailId` stays an owned string.
- No change to the label check's decisions, counters, API or SSE.

## Anti-goals

- A mail absent from a cut listing read as untagged (`complete` keeps
  its meaning).
- A guard that counts differently: it still counts ids listed, the tag
  labels together, a mail under two labels counted twice.
- A measuring test that is flaky or slow enough to be skipped: it runs
  in `mise run ci`.

## Mailbot's behavior (reference)

Mailbot's `claude_labels(keys) -> {id: key}`
(`app/providers/gmail.py:137-146`, `app/providers/outlook.py:243-251`)
lists per label and builds one dict from id to key. It has no guard and
measures nothing. Nothing to port: this is a server-side cost of the
rewrite's listing (every key per mail, a guard of 1,000,000 ids).

## Approaches

1. **List by key** (chosen). `Tagged` holds one set of mail ids per
   tool label read. The adapter fills each set page by page; the walk
   gathers, for a row, the keys of the sets that hold it. One copy of
   each id, no per-mail `Vec`, no index map, no conversion in
   `Run::start`: about 80 MB at rest at the guard, about 110 MB at peak
   while a set grows. It is also how Outlook (one filter per category)
   and IMAP (`SEARCH KEYWORD` or a folder per key) list.
2. Same contract, one map built by the adapter and moved, not copied,
   into `run.carried`. Removes the second map but keeps a `Vec` and a
   key `String` per mail: about 130 MB.
3. Lower the guard (for example to 250,000). Direct gain, but large
   mailboxes are cut sooner. It combines with either of the above;
   not taken.
4. Stream the listing into the walk: see the non-goals.

## Decisions

### Kept from Mailbot

- The listing reads per label, as Mailbot's `claude_labels` does.

### Changed from Mailbot

- Nothing new: the changes from Mailbot are those of the label listing
  limits spec (every key per mail, the guard).

### Dropped

- Nothing.

## Design

### `ports`

```rust
/// The mails under each tool label read: a key, and the mails that
/// carry it. A mail carrying several tags is in several sets.
///
/// No `Default`: an empty default would read as a complete listing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tagged {
    /// One entry per tool label read, in reading order. Two labels
    /// whose keys differ only in case are two entries; the caller
    /// compares keys as `box_tag` does.
    pub keys: Vec<(String, HashSet<ProviderMailId>)>,
    /// `false` when the provider cut the listing: a mail absent from
    /// every set may carry a tag, and the caller concludes nothing for
    /// it.
    pub complete: bool,
}
```

The doc of `MailProvider::tagged` states the contract for every
adapter: list per tool label, one set per label read, live or not; a
cut listing returns the sets as far as they go, the set being read
included. A label with no mail may be left out or given an empty set:
the caller reads both the same.

### `gmail`

- `tagged()` makes one `HashSet` per tag label and inserts each id as
  its page arrives: no per-label `Vec`, no index map. An id that
  `ProviderMailId::new` rejects is skipped, as today.
- `list_ids` gains a way to hand each page's ids to the caller
  (a callback or a sink) and still returns whether the label was read to
  the end; the guard logic does not change: `left` is shared across the
  labels, each page asks for at most `left.min(PAGE_SIZE)` ids, the same
  page-size and next-token rules decide `complete`.
- `locked_ids` keeps its `Vec<ProviderMailId>` result; it may use the
  same paging path.
- One `gmail_label_listing_cut` warning per cut listing, as today.

### `application`: the label check

- `run.carried` becomes `Option<Tagged>`, moved from the result of
  `tagged()` without a copy. `label_listing_cut` is set from
  `complete` as today.
- In `walk`, for each row: the keys of the sets that contain
  `row.provider_id`, gathered into a small `Vec<String>` (cloned keys,
  one per set that holds the mail: zero or one almost always), passed to
  `box_tag` with `complete`. `box_tag` and `label_check_step` do not
  change.
- The lookup costs one hash per tool label per row; a mailbox has a few
  tags.

### Fakes and wrappers

- The fake provider (`application/src/testing.rs`) builds the sets from
  its mails' tags and extra tags; `cut_tagged()` keeps working.
- The stub in `app/src/sync.rs` returns `Tagged { keys: Vec::new(),
  complete: true }`. The forwarding wrappers (`app/src/loops_e2e.rs`,
  `application/src/sync/account.rs`, `application/src/testing.rs`) do
  not change beyond types.

## Measuring

A dedicated integration test of the Gmail adapter, in its own test
binary (`adapters/gmail/tests/listing_memory.rs`) so no other test
allocates during the measure:

- A counting global allocator: `dhat` (a dev-dependency of the Gmail
  adapter only), in its testing mode. The workspace forbids
  `unsafe_code`, so the test cannot implement `GlobalAlloc` itself;
  `dhat::Alloc` is a safe `#[global_allocator]` and
  `dhat::HeapStats::get().max_bytes` gives the peak of the blocks
  allocated since the profiler started, which starts right before the
  call.
- A wiremock responder that serves pages of distinct ids derived from
  the page token, ending after a given count; the existing mock repeats
  the same 500 ids and measures nothing.
- 20,000 ids under one tag label: start the profiler, call
  `tagged()`, read the peak, divide by the ids. (100,000 ids take 25 s
  under dhat in a debug build; 20,000 take about 5 s and still tell the
  shapes apart: 240 bytes per id before, 102 after.)
  Assert it stays under a budget per id that today's code exceeds
  (the budget is 150 bytes: the test fails on `main` and passes after
  the change, with room for noise).
- The same at 1,000,000 ids, `#[ignore]`, printing without asserting
  (a hash table's bytes per id step with its capacity), run by hand to
  report the
  before and after figures in the pull request.

The measure covers the adapter only. `Run::start` no longer converts
anything: it moves the `Tagged` it receives, which the review checks.

## Bounds

- Memory at the guard, measured by `tests/listing_memory.rs` at
  1,000,000 ids: the adapter's peak falls from 254 MB to 111 MB (the
  set: 2^21 buckets of 25 bytes, old and new tables alive during a
  resize, one 16-byte id each, plus a page in flight). The issue's
  250 MB was an estimate of the whole; the adapter alone was already
  past it, and `Run::start` added its map on top. `Run::start` now
  adds nothing.
- Quota and time: unchanged (the same requests in the same order).

## Tests

Expected behavior comes from #160, the label listing limits spec and
the decisions above. The existing tests keep their meaning with the new
shape:

- `gmail` (`adapters/gmail/tests/read.rs`): the `tagged_*` tests assert
  on the sets: a mail under two labels is in both sets; the guard tests
  keep `complete` and the one warning; the set being read when the guard
  is hit holds the ids read so far.
- `gmail` (`adapters/gmail/tests/listing_memory.rs`): the measure above.
- `application` (label check): today's tests pass unchanged through the
  fake (several live labels, the cut listing, the counters, replay). One
  case: a mail in the sets of two labels whose keys differ only in case
  reads `Tagged`, as with today's per-mail keys.
- `testing.rs` self-tests: the fake's `tagged()` builds one set per key
  and honours `cut_tagged()`.

## Documentation

- `server/crates/adapters/gmail/README.md`: the listing paragraph gains
  the memory at the guard (about 110 MB at peak).
- `README.md`: no change (it states the guard, not the memory).
- Doc comments: `MailProvider::tagged`, `Tagged`, `LISTING_LIMIT`,
  `Run::carried`.
- Specs: the label listing limits spec's memory line points to this
  spec; its history stays.
- No API change: `api/openapi.json` is not regenerated.
- Comments on #27 and #28: the shape `tagged()` must return.

## Left to the builder

- Callback or sink for the pages of `list_ids`.
- The exact budget per id, within the rule above.
- Whether `walk` gathers keys into a `Vec<String>` or `box_tag` takes an
  iterator of `&str` (a `domain` signature change, allowed if its tests
  stay).

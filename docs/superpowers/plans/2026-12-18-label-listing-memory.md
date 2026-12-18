# Label listing memory Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Lower the peak memory of the label listing at the 1,000,000 id
guard by listing one set of mail ids per tool label (#160).

**Architecture:** `ports::Tagged` changes from per-mail keys to per-key
sets. The Gmail adapter fills one `HashSet<ProviderMailId>` per tag
label page by page; the label check moves the `Tagged` into the run and
gathers a row's keys from the sets. A `dhat` test in its own binary
measures the adapter's peak.

**Tech Stack:** Rust workspace in `server/`, wiremock, `dhat` (new
dev-dependency).

**Spec:** `docs/superpowers/specs/2026-12-18-label-listing-memory-design.md`

Worktree: `~/Developer/Cyboooooorg/um-perf-label-listing-memory`, branch
`perf/label-listing-memory`. Paths below are under `server/crates/`
unless they start with `docs/` or `server/`.

## Global Constraints

- `LISTING_LIMIT` stays `1_000_000`; the guard counts ids listed, the
  tag labels together, shared through `left`, exactly as today.
- `complete` keeps its meaning; one `gmail_label_listing_cut` warning
  per cut listing, never a mail id in it.
- `locked_ids` and `LockedIds` keep their shape.
- `box_tag` and `label_check_step` (in `domain`) do not change.
- `unsafe_code` is forbidden workspace-wide: the measure uses
  `dhat::Alloc`, no hand-written `GlobalAlloc`.
- No API change: `api/openapi.json` is not regenerated.
- Test data is invented (the repository is public).
- Commits follow Conventional Commits with the session's attribution
  lines; scope `gmail` or none.

## Review Focus

- A mail under two labels whose keys differ only in case: two sets, read
  as one `Tagged` key (Task 2, application test).
- The set being read when the guard cuts keeps the ids read so far
  (Task 2, `tagged_stops_at_the_listing_guard`).
- A cut listing: a mail in no set reads `Unknown`, never `Untagged`
  (covered today by `cut_tag_listing_touches_no_untagged_mail`, kept).
- An id `ProviderMailId::new` rejects is skipped without counting
  against anything but the guard (today's behavior, kept by the
  adapter's skip).
- The measure is not polluted by another test in the same binary: one
  profiler at a time (Task 1, a static `tokio::sync::Mutex`, so no
  `std` lock is held across an `.await`: clippy runs with
  `-D warnings`).

---

### Task 1: Measure the peak of `tagged()` (test first, no commit)

**Files:**

- Create: `adapters/gmail/tests/listing_memory.rs`
- Modify: `server/Cargo.toml` (`[workspace.dependencies]`:
  `dhat = "0.3"`), `adapters/gmail/Cargo.toml` (`[dev-dependencies]`:
  `dhat.workspace = true`)

**Interfaces:**

- Consumes: `adapters/gmail/tests/common/mod.rs` (`mod common;`:
  `env()`, `mount_token`, `credentials()`, `json`),
  `MailConnector::open` (copy the 6-line `open` helper of `read.rs`),
  `MailProvider::tagged`.
- Produces: nothing used by Task 2 besides the test itself.

- [ ] **Step 1: Write the test binary**

  - `#[global_allocator] static ALLOC: dhat::Alloc = dhat::Alloc;`
  - `static ONE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());`,
    locked by each test so two profilers never run at once
    (`--include-ignored`); a `std` mutex held across `.await` fails
    clippy's `await_holding_lock`.
  - A wiremock `Respond` impl `Pages { pages: u64 }` on
    `GET /gmail/v1/users/me/messages`: page `n` (`pageToken` absent is
    `0`, else the token parsed as `u64`) serves 500 ids
    `format!("{:016x}", n * 500 + i)` (Gmail-like 16 hex chars), with
    `nextPageToken = (n + 1).to_string()` unless `n + 1 == pages`.
  - Labels: one tag label,
    `{"labels":[{"id":"Label_1","name":"Mailbot/news","type":"user"}]}`
    on `/gmail/v1/users/me/labels`.
  - `async fn peak_per_id(pages: u64) -> usize`: open the provider,
    mount the mocks, build
    `dhat::Profiler::builder().testing().build()` (tests run on
    tokio's current-thread runtime, so the profiler may live across the
    `.await`) right before
    `provider.tagged().await`, keep the result alive, read
    `dhat::HeapStats::get().max_bytes`, assert the listing is complete
    and holds `pages * 500` ids (through the shape of the time: today
    `items.len()`, after Task 2 the set of `"news"`), return
    `max_bytes / (pages * 500)`. If dhat writes a file on drop, send it
    to `std::env::temp_dir()`; nothing may land in the repository.
  - Tests:

    ```rust
    /// Budget per listed id, calibrated in Task 2 Step 4: today's
    /// code exceeds it, the per-label sets stay under it.
    const BUDGET: usize = 150;

    #[tokio::test]
    async fn tagged_peak_per_id_stays_under_budget() {
        let per_id = peak_per_id(200).await; // 100,000 ids
        assert!(per_id <= BUDGET, "{per_id} bytes per id");
    }

    #[tokio::test]
    #[ignore = "1,000,000 ids, run by hand for the PR figures"]
    async fn tagged_peak_at_the_guard() {
        let per_id = peak_per_id(2_000).await;
        // 1,000,000 ids: bytes per id and MB in total are the same number.
        eprintln!("peak at the guard: {per_id} bytes per id, about {per_id} MB");
    }
    ```

    The guard variant only prints: the sets' bytes per id are not the
    same at 100,000 and 1,000,000 ids (hash table capacity steps), so
    one budget cannot fit both.

- [ ] **Step 2: Run it on today's code and record the baseline**

  Run from `server/`:
  `cargo test -p gmail --test listing_memory -- --nocapture` and
  `cargo test -p gmail --test listing_memory -- --ignored --nocapture`.
  Expected: the first FAILS, the second PASSES (it only prints); both
  figures near 200 bytes per id (the adapter's share of the 250 MB;
  dhat counts requested bytes, not the allocator's rounding). Write both
  figures down for the PR. If the 100,000 figure is under 150, stop and
  report: the budget rule of the spec cannot hold.

  Do not commit: the test fails until Task 2.

### Task 2: List tagged mails as one set per label

One commit: the port's type change breaks every implementer at once.

**Files:**

- Modify: `ports/src/mail_provider.rs:86-96` (`Tagged`), `:264-274`
  (`MailProvider::tagged` doc)
- Modify: `adapters/gmail/src/provider.rs:23-28` (`LISTING_LIMIT` doc),
  `:112-169` (`list_ids`), `:251-262` (`ids_of_label`), `:444-478`
  (`tagged`), `:480-498` (`locked_ids`, follows the new paging only if
  the builder makes `list_ids` page-callback-only)
- Modify: `application/src/sync/label_check.rs:439` (`carried`),
  `:499-503` (`Run::start`), `:727-760` (`walk`)
- Modify: `application/src/testing.rs:2460-2485` (fake `tagged`),
  `:1385-1410` (self-test)
- Modify: `app/src/sync.rs:345-350` (stub)
- Test: `adapters/gmail/tests/read.rs` (`keys_per_mail` and the
  `tagged_*` tests), `adapters/gmail/tests/listing_memory.rs`,
  `application/src/sync/label_check.rs` (one new test)
- Docs: `adapters/gmail/README.md:95-100`,
  `docs/superpowers/specs/2026-12-17-label-listing-limits-design.md`
  (the memory line of "Bounds and quota")

**Interfaces:**

- Produces:

  ```rust
  // ports
  #[derive(Clone, Debug, PartialEq, Eq)]
  pub struct Tagged {
      pub keys: Vec<(String, HashSet<ProviderMailId>)>,
      pub complete: bool,
  }
  ```

  Doc comments as written in the spec's `ports` section, including the
  contract for every adapter on `MailProvider::tagged`.
- `Run::carried: Option<Tagged>`.

- [ ] **Step 1: Adapt the tests to the new shape (they stop compiling)**

  - `read.rs`: `keys_per_mail(&Tagged) -> Vec<(&str, Vec<&str>)>`
    rebuilt from the sets: every id of every set, its keys sorted, the
    result sorted by id. The existing expected values of
    `tagged_lists_each_mailbot_label` and
    `tagged_reports_every_tag_of_a_mail` stay as they are.
  - `tagged.items.len()` becomes the count of distinct ids across the
    sets (a helper `listed(&Tagged) -> usize`); the expected numbers
    (`500`, `2`) stay.
  - `tagged_stops_at_the_listing_guard` also asserts the set of `news`
    (Label_9) holds the 500 ids read before the cut.
  - `listing_memory.rs`: read the count from the set of `"news"`.
  - `testing.rs` self-test: the first `tagged()` equals
    `Tagged { keys: vec![("work", {m1})], complete: true }`; after
    `add_tag("m1", "news")`,
    `fake.tagged().await.unwrap().keys` equals
    `[("work", {m1}), ("news", {m1})]`; after `cut_tagged()`, `keys`
    equals `[("work", {m1})]` and `complete` is `false`.
  - New in `label_check.rs`, next to
    `sync_classifies_an_unclassified_mail_with_several_tags`:

    ```rust
    #[tokio::test]
    async fn keys_differing_in_case_read_as_one_tag() {
        let f = checking().await;
        let id = stored(&f, "m1", None, Some("news")).await;
        f.provider.add_tag("m1", "News");
        let counts = done(&f, false).await;
        assert_eq!(category(&f, id), tagged("news"));
        assert_eq!(counts.adopted, 1);
    }
    ```

    The fake groups keys exactly, so `news` and `News` are two sets: the
    walk passes both keys and `box_tag` folds them into one (it already
    does with per-mail keys, so this test pins the behavior rather than
    failing first). That the walk gathers every set holding a mail, and
    not only the first, is pinned by the existing
    `sync_classifies_an_unclassified_mail_with_several_tags` and
    `several_tags_are_never_adopted` (`news` and `work`: a walk that
    stops at the first set reads `Tagged` and adopts).

- [ ] **Step 2: Change `Tagged` and every implementer**

  - `ports`: the type and docs above.
  - Fake: one entry per distinct tag string, in first-seen order over
    `state.mails` (main tag, then extra tags), each set holding the
    mails that carry it; `complete` from `cut_tagged` as today.
  - Stub in `app/src/sync.rs`: `Tagged { keys: Vec::new(), complete:
    true }`.
  - Gmail `tagged()`: for each `(label, key)` of `tag_labels()`, a
    `HashSet<ProviderMailId>` filled as each page arrives; no per-label
    `Vec<String>`, no `at` map. `list_ids` hands each page to the caller
    (callback or sink: builder's choice) and returns
    `(read: usize, complete: bool)` or equivalent, with today's rules:
    `limit == 0` sends nothing and is a cut; `maxResults =
    remaining.min(PAGE_SIZE)`; a page with more ids than `remaining` is
    cut to `remaining` before it is handed over and reported cut; no
    token is complete before the `== limit` check. `read` counts the ids
    handed over, rejected ones included, as `ids.len()` does today.
    `left -= read`. A rejected id is skipped. Push `(key, set)` even when
    the label is cut, then break.
  - `locked_ids`: same result as today (it may collect the pages into
    its `Vec<ProviderMailId>`).
  - `Run::start`: `run.counts.label_listing_cut = !tagged.complete;
    run.carried = Some(tagged);`.
  - `walk`: take `self.carried` as `listing`; per row, the keys of the
    entries whose set contains `row.provider_id`, cloned into a
    `Vec<String>`, passed to `box_tag(&keys, &self.tags,
    listing.complete)`.
  - `LISTING_LIMIT` doc: add the memory at the guard (one copy of each
    id; the measured figure, filled in at Step 5).

- [ ] **Step 3: Run the tests**

  Run from `server/`:
  `cargo test -p gmail -p application -p app -p ports`.
  Expected: PASS, including `tagged_peak_per_id_stays_under_budget`
  (estimate: about 65 bytes per id at 100,000). Then
  `cargo test -p gmail --test listing_memory -- --ignored --nocapture`:
  PASS; write the figure down next to Task 1's (estimate: about 95 at
  1,000,000, the set's table at 2^21 buckets).

- [ ] **Step 4: Calibrate the budget**

  Set `BUDGET` from the 100,000 figures: about 1.5 times the after
  figure, and well under the before figure. Rerun Step 3's first
  command: PASS.

- [ ] **Step 5: Docs**

  - `adapters/gmail/README.md`, the listing paragraph: one sentence,
    "Each listed id is held once, in a set per tag label: about
    <measured> MB at peak at the guard.", with the 1,000,000 figure.
  - Label listing limits spec, "Bounds and quota", the memory line:
    append "Lowered to about <measured> MB by
    `2026-12-18-label-listing-memory-design.md` (#160)."
  - Spec of this branch, "Bounds": replace the estimates with the
    measured figures.

- [ ] **Step 6: Checks and commit**

  Run `npm ci` in `client/` if `client/node_modules` is missing, then
  `mise run ci`. Expected: PASS.

  ```bash
  git add -A server docs
  git commit -m "perf: list tagged mails as one set per label" # body: what and why, Closes: #160, attribution lines
  ```

### Task 3: Tell the future adapters

- [ ] **Step 1: Comment on #27 and #28**

  One comment each: `MailProvider::tagged` now returns one set of mail
  ids per tool key read (`ports::Tagged`), filled per key (Outlook: one
  filter per category; IMAP: `SEARCH KEYWORD` or a folder per key), the
  shared guard and `complete` as documented on the trait; link the spec
  path on `main` once merged, the branch until then.

- [ ] **Step 2: Hand over**

  End-of-branch agents per `CLAUDE.md` (`branch-reviewer`,
  `test-reviewer`, `issue-auditor`), then `pr-shepherd`. The PR body
  carries the before and after figures and `Closes #160`.

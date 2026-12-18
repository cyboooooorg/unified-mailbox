# Unread Listing Completeness Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A listed mail absent from a cut Gmail unread listing gets an
unknown read state, and reconciliation keeps the stored one.

**Architecture:** `ports::Listed.is_read` and `domain::Seen.is_read`
become `Option<bool>`; `reconcile_step` writes the read state only for
`Some`. The Gmail adapter keeps the unread listing's `complete` flag and
reports `None` for an id absent from a cut unread set.

**Tech Stack:** Rust workspace in `server/` (tokio, wiremock for the
Gmail adapter tests).

**Spec:** `docs/superpowers/specs/2026-12-18-unread-listing-complete-design.md`

## Global Constraints

- Work in `~/Developer/Cyboooooorg/um-fix-unread-listing-complete`,
  branch `fix/unread-listing-complete`.
- Both Gmail calls keep the same limit; no new warning or log code.
- `Listing.complete` keeps its meaning (presence only).
- No API change: `api/openapi.json` is not regenerated.
- Test data is invented; no test touches the network.
- Commits follow Conventional Commits, scope `gmail` or `domain` or
  none, footer `Refs: #119`, then the attribution lines.
- `mise run ci` passes at the end of each task (run `npm ci` in
  `client/` once first).

## Review Focus

1. A mail in the unread set of a cut unread listing is still reported
   `Some(false)`, so a mail turned unread in the webmail is still
   written unread (Task 2, `unread_listing_has_the_same_limit` asserts
   `a` is `Some(false)`).
2. A complete unread listing still reports `Some(true)` for an absent
   id, even when the all-ids listing is cut (Task 2,
   `cut_all_ids_with_complete_unread_listing_knows_read`; the uncut case
   stays pinned by `list_marks_unread_from_second_listing`).
3. A stored `None` read state listed as unknown stays `None`: it is not
   learned as `false` (Task 1 test
   `unknown_box_read_state_keeps_the_stored_one`, second case).
4. An unknown read state is not counted in `reconciled.read` and writes
   no audit entry (Task 1 application test).
5. A mail with an unknown read state still gets its other updates
   (location, provider id, key, un-gone) (Task 1 domain test
   `unknown_read_state_keeps_other_updates`).

---

### Task 1: Carry an unknown read state through reconciliation

**Files:**
- Modify: `server/crates/ports/src/mail_provider.rs:60-74` (`Listed`,
  `Listing` docs)
- Modify: `server/crates/domain/src/reconcile.rs:42-50` (`Seen`),
  `:125-160` (`reconcile_step` and its doc), tests module (the `seen()`
  helper at `:320` and the `listed()` helper at `:726` build
  `Seen`; `read_in_the_box` at `:532` and the test at `:622` assign
  `s.is_read = true`, which becomes `Some(true)`)
- Modify: `server/crates/application/src/sync/reconcile.rs:294-299`
  (`seen_of`), `:317-336` (`folder()` helper)
- Modify: `server/crates/application/src/testing.rs:2175-2188`
  (fake `listing`), plus a new method next to `set_box_read` (`:2317`)
- Modify: `server/crates/app/src/sync.rs:289-300` (stub)
- Modify: `server/crates/adapters/gmail/src/provider.rs:207-216`
  (`Some(!unread.contains(..))`, behavior unchanged in this task)
- Modify: `server/crates/adapters/gmail/tests/read.rs` (the read
  assertions of `unread_listing_has_the_same_limit`, `:213-218`, and
  `list_marks_unread_from_second_listing`, `:313-319`, compare
  `Option<bool>`)
- Test: `server/crates/domain/src/reconcile.rs` (tests module),
  `server/crates/application/src/sync/account.rs` (tests next to
  `unknown_read_state_is_written_not_counted`, `:3254`)

**Interfaces:**
- Produces: `ports::Listed { id, key, is_read: Option<bool> }`;
  `domain::Seen { provider_id, key, location, is_read: Option<bool> }`;
  `FakeMailProvider::set_box_read_unknown(&self, id: &str)`
  (`application/src/testing.rs`): from then on `list` reports
  `is_read: None` for that mail. Kept separate from the mail's own
  `meta.is_read`, so a fake mail whose read state is `None` still lists
  as `Some(false)`, as today.

- [ ] **Step 1: Write the failing domain tests** in the
  `domain/src/reconcile.rs` tests module, using its `stored()` and
  `seen()` fixtures (`seen()` now sets `is_read: Some(false)`):

```rust
#[test]
fn unknown_read_state_writes_nothing() {
    let mut s = seen(Location::Inbox);
    s.is_read = None;
    let mut st = stored(Location::Inbox);
    st.is_read = Some(true);
    assert_eq!(step(&st, &s), ReconcileStep::Nothing);
    st.is_read = None;
    assert_eq!(step(&st, &s), ReconcileStep::Nothing);
}

#[test]
fn unknown_read_state_keeps_other_updates() {
    let mut s = seen(Location::Junk);
    s.is_read = None;
    let mut st = stored(Location::Inbox);
    st.is_read = Some(true);
    let u = update(step(&st, &s));
    assert_eq!(u.location, Some(Location::Junk));
    assert_eq!(u.is_read, None);
}
```

- [ ] **Step 2: Write the failing application tests** in
  `application/src/sync/account.rs`, next to
  `unknown_read_state_is_written_not_counted`:

```rust
#[tokio::test]
async fn unknown_box_read_state_keeps_the_stored_one() {
    let f = reconciling().await;
    let known = seed(&f, "m1", Location::Inbox, t0() - hours(1)).await; // stored Some(false)
    f.provider.set_box_read("m1", true);
    f.provider.set_box_read_unknown("m1");
    let unknown = seed_with(&f, "m2", Location::Inbox, t0() - hours(1), None, None).await;
    f.provider.set_box_read_unknown("m2");
    let report = f.pass().await;
    assert_eq!(row(&f, known).is_read, Some(false));
    assert_eq!(row(&f, unknown).is_read, None);
    assert_eq!(report.reconciled, ReconcileCounts::default());
    assert!(f.mails.audit().is_empty());
}
```

- [ ] **Step 3: Run them to see them fail**

Run: `cd server && cargo test -p domain reconcile && cargo test -p application unknown_box_read_state`
Expected: compile errors (`Seen.is_read` is `bool`,
`set_box_read_unknown` does not exist).

- [ ] **Step 4: Change the types and the step**
  - `Listed.is_read: Option<bool>` with the doc of the spec ("`None`
    when the provider could not tell it (for Gmail: absent from a cut
    unread listing). The caller keeps what it stored."). `Listing.complete`
    doc gains: it covers presence only; read state is per item.
  - `Seen.is_read: Option<bool>`; `reconcile_step` writes `is_read`
    only for `Some(v)` with `stored.is_read != Some(v)` (the
    `inventory_step` pattern at `:235`); its doc says `None` keeps the
    stored read state.
  - `seen_of` copies `item.is_read`.
  - Fake: a `HashSet<ProviderMailId>` in `MailState` of ids whose
    read state is unknown; `set_box_read_unknown` adds to it (panics on
    an unknown mail, like `set_box_read`); `listing` reports `None` for
    those, else `Some(m.meta.is_read.unwrap_or(false))` as today.
  - Stub in `app/src/sync.rs`: `Some(false)`. `folder()` helper takes
    `(id, Option<bool>)` or wraps in `Some`; Gmail `listing` wraps its
    current value in `Some`; Gmail `read.rs` assertions compare
    `Option<bool>` (`Some(false)`, `Some(true)`).

- [ ] **Step 5: Run the tests**

Run: `cd server && cargo test -p domain reconcile && cargo test -p application`
Expected: PASS, including `unknown_read_state_is_written_not_counted`,
`box_read_updates_without_audit` and
`cut_listing_locates_nothing_but_updates_listed`.

- [ ] **Step 6: Run `mise run ci`** — Expected: all green.

- [ ] **Step 7: Commit**

```bash
git add server/crates
git commit -m "fix: keep the stored read state when a listing cannot tell it" -m "Refs: #119"
```

(Add the attribution lines to the message.)

---

### Task 2: Gmail reports an unknown read state for a cut unread listing

**Files:**
- Modify: `server/crates/adapters/gmail/src/provider.rs:195-218`
  (`listing`)
- Test: `server/crates/adapters/gmail/tests/read.rs:179-220`
  (`unread_listing_has_the_same_limit`) and a new test after it
- Docs: `server/crates/adapters/gmail/README.md` (the `list`
  paragraph), `README.md` (reconciliation paragraph, around line 266),
  `server/crates/adapters/gmail/src/provider.rs` doc of `listing`

**Interfaces:**
- Consumes: `ports::Listed.is_read: Option<bool>` (Task 1).

- [ ] **Step 1: Change the existing test's expectation** in
  `unread_listing_has_the_same_limit`: collect
  `(i.id.as_str(), i.is_read)` as `Vec<(&str, Option<bool>)>` and assert

```rust
assert_eq!(read, [("a", Some(false)), ("b", None)]);
assert!(!listing.complete);
```

  (`b` is absent from an unread listing cut at token `u2`.)

- [ ] **Step 2: Add `cut_all_ids_with_complete_unread_listing_knows_read`**:
  limit 2, the all-ids query answers `["a", "b"]` with a next token
  (cut), the unread query answers `["a"]` with no token (complete).
  Assert `[("a", Some(false)), ("b", Some(true))]` and
  `!listing.complete`. Mount mocks as the test above does.

- [ ] **Step 3: Run them**

Run: `cd server && cargo test -p gmail --test read -- unread_listing_has_the_same_limit cut_all_ids`
Expected: `unread_listing_has_the_same_limit` FAILS (`b` is
`Some(true)`); the new test already passes (it pins the complete
unread case against a wrong fix that reports `None` whenever a
listing is cut).

- [ ] **Step 4: Keep the flag in `listing`**: bind
  `let (unread, unread_complete) = self.list_ids(&unread_query, limit).await?;`
  then `is_read` is `Some(false)` for an id in the set, `Some(true)`
  when absent and `unread_complete`, `None` otherwise. Doc of
  `listing` states it.

- [ ] **Step 5: Run the Gmail tests**

Run: `cd server && cargo test -p gmail`
Expected: PASS.

- [ ] **Step 6: Documentation**
  - Gmail README, `list` paragraph: a mail absent from a cut unread
    listing is reported with an unknown read state; the caller keeps
    the stored one.
  - `README.md` reconciliation paragraph (`:264-272`, "A stored mail
    read, unread or moved ... takes that state"): add that a read state
    the mailbox could not tell (a cut unread listing) is kept as
    stored.

- [ ] **Step 7: Run `mise run ci`** — Expected: all green.

- [ ] **Step 8: Commit**

```bash
git add server/crates/adapters/gmail README.md
git commit -m "fix(gmail): keep the completeness flag of the unread listing" -m "Closes: #119"
```

(Add the attribution lines to the message.)

---

### Task 3: Tell the future adapters (main session, after the PR is open)

- [ ] Comment on #27 (Outlook) and #28 (IMAP): `Listed.is_read` is
  `Option<bool>`; an adapter that reads the read state per mail reports
  `Some`, and `None` only when it cannot tell.

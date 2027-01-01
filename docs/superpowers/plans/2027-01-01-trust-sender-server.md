# Trust a sender from a mail: server plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:executing-plans
> to implement this plan task by task.

**Goal:** `GET` and `POST /api/v1/mails/{id}/trust-sender`, undone by the
existing undo route.

**Architecture:** a use case, `TrustSender`, picks the mails through
`MoveRepository`, adds the pattern through `AddTrustedSender`, and hands the
mails to `MoveMails::run`. The move job remembers the pattern it added.

**Tech Stack:** Rust, sqlx, axum, utoipa.

**Spec:** `docs/superpowers/specs/2027-01-01-trust-sender-design.md`

## Global constraints

- `application` depends on `domain` and `ports` only.
- Test data is invented, on `example.test` and the like.
- The contract is regenerated in the commit that changes the routes.
- No heavy run while the other session holds the machine.

## Review focus

- A junk mail the user put in the trash from a webmail stays there.
- A mail of `notexample.com` does not match `example.com`.
- A mail locked between the request and its turn stays, the asked one moves.
- A second undo does not remove a pattern trusted again since.
- A subdomain of a trusted domain is not added again.

## Task 1: domain

**Files:** `server/crates/domain/src/sender.rs`

**Produces:** `TrustedPattern::covers(&self, other: &TrustedPattern) -> bool`,
`TrustedSet::covers(&self, pattern: &TrustedPattern) -> bool`.

- [ ] Test: a domain covers itself, its subdomains and their addresses; not
  its parent, not `notexample.com`; an address covers only itself.
- [ ] Implement, sharing the suffix check of `matches`. Commit with task 2.

## Task 2: storage

**Files:** `ports/src/moves.rs`, `adapters/sqlite/src/moves.rs`,
`adapters/sqlite/migrations/0038_move_jobs_trusted.sql`,
`application/src/testing.rs`, `application/src/mails/announced_moves.rs`

**Produces**, on `MoveRepository`:

```rust
async fn trust_subject(&self, id: MailId) -> Result<Option<TrustSubject>, RepositoryError>;
async fn rescuable(&self, pattern: &TrustedPattern) -> Result<Vec<MailId>, RepositoryError>;
async fn note_trusted(&self, job: JobId, pattern: &TrustedPattern) -> Result<(), RepositoryError>;
async fn trusted_by(&self, job: JobId) -> Result<Option<String>, RepositoryError>;

pub struct TrustSubject {
    pub account: AccountId,
    pub sender: Option<EmailAddress>,
    pub authenticated: bool,
    pub phishing: bool,
    pub sent: bool,
    /// In the junk, and still in its mailbox.
    pub in_junk: bool,
}
```

- [ ] SQLite tests: `rescuable` with one row per reason to be left out (place,
  DMARC, phishing, either review, lock, gone, sent, other domain); the facts of
  `trust_subject`; the pattern of a job, and `None` for a plain move.
- [ ] Implement; the SQL filters on the junk, `TrustedPattern::matches` on the
  sender. Commit: `feat(sqlite): pick the junk mails of a trusted sender`.

## Task 3: use case and undo

**Files:** create `application/src/mails/trust_sender.rs`; modify
`move_mails.rs`, `mod.rs`

**Produces:**

```rust
pub struct TrustPreview { pattern: TrustedPattern, trusted: bool, rescues_mail: bool, others: usize }
pub enum TrustSenderError { NotFound, Sent, NotVerified, Repository(RepositoryError) }
impl TrustSender {
    pub async fn preview(&self, id: MailId) -> Result<TrustPreview, TrustSenderError>;
    pub async fn execute(&self, id: MailId, actor: &Actor) -> Result<MailJob, TrustSenderError>;
}
```

- `MoveMails::run` takes a `Scope` in place of `spare_locked`: which locked
  mails stay, and whether only the junk is left.
- [ ] Tests: every rule of the spec and every line of the review focus.
- [ ] Implement; `UndoMove::execute` removes the pattern of the job after
  `open_undo`, ignoring one that is gone.
- [ ] Commit: `feat(app): trust a sender from one of its mails`.

## Task 4: routes

**Files:** `http/src/moves.rs`, `http/src/error.rs`, `http/src/state.rs`,
`http/tests/mails.rs`, `http/tests/contract.rs`, `README.md`,
`api/openapi.json`, `client/src/lib/api/schema.d.ts`, client error messages if
the client lists every code.

- [ ] Tests: preview, post then undo, each refusal with its code, 401.
- [ ] Implement, regenerate the contract, document in the README next to
  `archive-sender` and under "Trusted senders".
- [ ] Commit: `feat(api): trust a sender from one of its mails`.

## Task 5: proof

- [ ] `mise run ci`, then real Gmail and Outlook test accounts on copies of
  the data, deleted afterwards.
- [ ] `branch-reviewer` and `test-reviewer`, then `issue-auditor`; the pull
  request; `develop`.

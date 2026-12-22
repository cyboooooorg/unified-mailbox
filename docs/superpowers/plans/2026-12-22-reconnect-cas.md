# Reconnect compare-and-set implementation plan

**Goal:** marking an account for reconnection clears only the credentials
that were refused (#175).

**Architecture:** the provider error names the refused credentials; the
sync hands them to `MarkForReconnect`; the repository compares them with the
row in one write transaction.

**Spec:** `docs/superpowers/specs/2026-12-22-reconnect-cas-design.md`

## Global constraints

- No secret in `Debug`, `Display`, logs or audit entries.
- `server/crates/domain` and the HTTP contract do not change.
- Invented test data only; tests before code; one commit per task, with its
  documentation.

## Review focus

- A token rotated on a 401 and refused again: marked, not skipped forever.
- A rotation whose store failed, then a refusal: the value in the database is
  the one named.
- A slot emptied by another pass: nothing marked, the next pass marks.
- A 403 for a missing scope names the credentials too, not only a 401.

## Task 1: the adapters name the refused credentials

Files: `ports/src/mail_provider.rs`; `adapters/gmail/src/{credentials,http,
labels,lib,provider}.rs`; `adapters/outlook/src/{credentials,http,token}.rs`;
their tests and READMEs.

Produces:

- `MailProviderError::Reconnect { detail: String, refused: Option<ProviderCredentials> }`
- `MailProviderError::refusing(self, &ProviderCredentials) -> Self`: names
  them on a `Reconnect`, leaves any other error alone.
- `ProviderCredentials: PartialEq + Eq`.

- [ ] Tests: each `Reconnect` path expects the right `refused`: Gmail second
  401, 403, `invalid_grant`, unreadable; Outlook the same, plus the rotated
  value after a second 401, the stored one after a failed store, and `None`
  on an empty slot.
- [ ] Watch them fail, implement, watch them pass, commit.

## Task 2: the mark compares

Files: `ports/src/accounts.rs`; `adapters/sqlite/src/accounts.rs`;
`application/src/{testing.rs,accounts/mark_for_reconnect.rs,sync/account.rs}`;
`README.md`, `adapters/sqlite/README.md`.

Produces:

- `enum Refused { Credentials(ProviderCredentials), Undecryptable }` in
  `ports`
- `AccountRepository::mark_for_reconnect(&self, AccountId, &Refused, &str, AuditEntry) -> Result<bool, RepositoryError>`
- `MarkForReconnect::execute(&self, AccountId, &Refused, &str)`

- [ ] Tests on SQLite and on the use case: other credentials, undecryptable
  still so, undecryptable then reconnected, removing (both variants), equal.
- [ ] Tests on the sync, at both call sites: a reconnection during the pass
  leaves credentials, audit and events alone; a token rotated through the
  sink then refused is marked; `refused: None` marks nothing.
- [ ] Watch them fail, implement, watch them pass, commit.

## Task 3: end of branch

- [ ] `npm ci` in `client/`, `mise run ci`, the end-of-branch agents, fixes,
  then the pull request with `Closes #175`.

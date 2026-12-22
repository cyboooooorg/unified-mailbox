# Marking an account for reconnection is a compare-and-set

Issue: #175. Follows the Outlook adapter (#27).

## Why

`mark_for_reconnect` clears whatever credentials the account holds. A pass
that fails on an old grant can therefore clear the ones a reconnection has
just written, and the user has to connect the account again. Gmail and
Outlook are both affected.

## Goals

- Only the credentials that were refused are cleared.
- When the database holds others: no mark, no audit entry, no event.
- An account whose stored grant is dead still ends up marked.

Non-goals: the history pass still marks nothing; the HTTP API and the
database schema do not change; #182 is separate.

## Approaches

The value a pass was opened with is not enough:

- Outlook rotates the refresh token on each refresh. After a 401 the adapter
  refreshes, stores V2, and a second 401 ends the pass opened with V1. The
  next pass does the same from V2 to V3: the account would never be marked.
- The Outlook token cache is shared by the passes of an account. After a
  restart a late pass can put the older grant back in it, and a pass opened
  with the good one then fails because of the old one.

Considered:

1. **The error names the refused credentials** (chosen). Taken together with
   the access token of the refused call, so nothing can change in between.
   Costs a field on `MailProviderError::Reconnect`.
2. Follow the rotations in the `CredentialsSink`. The cache keeps the sink of
   its first `open`, so a pass does not see every rotation it depends on.
3. A method on `MailProvider` giving its current credentials. The cache may
   have been emptied or replaced since the error.

## Design

### Ports

- `MailProviderError::Reconnect { detail, refused }`, with
  `refused: Option<ProviderCredentials>`: the refused credentials, as last
  known to be stored. `None` when the adapter cannot tell, or when no stored
  credentials are involved (a code exchange). `Debug` and `Display` never
  show the value.
- `enum Refused { Credentials(ProviderCredentials), Undecryptable }`.
- `mark_for_reconnect(id, refused, code, audit)` clears the credentials in
  one write transaction, only when the row still holds what was refused:
  - `Credentials`: the decrypted value is equal. A stored value that cannot
    be decrypted is not equal.
  - `Undecryptable`: the stored value still cannot be read. A reconnection
    writes a readable one, so it is kept. The ciphertext never leaves the
    SQLite adapter.
  - NULL credentials, an unknown account or one being removed: `false`.

### Adapters

- **Gmail** names the credentials the provider was opened with: they never
  change.
- **Outlook** names the slot's `stored` value, read under the slot's lock with
  the access token used, or on the refresh that was refused. After a failed
  store it is still what the database holds. An empty slot (another pass's
  refusal emptied it, or the grant was revoked) gives `None`.
- Credentials the adapter cannot parse at `open` are named as given.

### Application

- The sync carries `refused` from the error to `MarkForReconnect`, at both
  call sites. `secret_undecryptable` uses `Refused::Undecryptable`.
- `None` marks nothing and logs a code. The next pass opens from the database
  and names what it finds refused.
- A pass that marks nothing still ends there, and records nothing.

## Limits

In rare races the mark comes one pass later. If a store reported a failure
but was written, the named value is older than the row: the next `open`
corrects the slot.

## Tests

- A reconnection during a failing pass: the new credentials, the audit log
  and the events are untouched, at both call sites.
- A token rotated during the pass, then refused: marked.
- A slot holding an older grant than the database: not marked.
- Undecryptable credentials: marked; reconnected meanwhile: not marked.
- An account being removed: not marked, in both variants.
- `refused: None`: not marked.
- Each adapter names the right value on each `Reconnect` path.

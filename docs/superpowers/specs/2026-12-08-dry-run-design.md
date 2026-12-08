# Dry-run mode: stored mode, switch, origins

Issue: #23 (phase #3, roadmap #60). Related: #22 (process-mail, the
first consumer), #12 (configuration, `DRY_RUN`), #26 (audit), #18
(sync loop), #44 (rules), #42 (muted threads), #48 (confirmed-spam
purge), #77 (client style, before any screen).

## Intent

Dry-run lets the user watch what the server would do before it touches
a mailbox. #22 already reads a `Mode` from `Deps.mode`, built once at
startup from `DRY_RUN`: changing it needs a restart, and nothing says
which other actions dry-run blocks. This step makes the mode a setting
the client changes at runtime, asks the server, not only the client,
for a confirmation before going active, and writes in `domain` the
closed list of action origins with whether each applies in dry-run, so
that every later action (rules, mute, purge, manual actions) asks one
function instead of deciding on its own.

Server and API only: no client screen before the style discussion
(#77).

## Goals

- The mode stored in `settings`, `DRY_RUN` as its default.
- Use cases read the current mode at each run, without a restart.
- `GET`/`PUT /api/v1/settings/mode`, with a server-side confirmation to
  go active, a `setting` audit entry and `settings_changed` on SSE.
- `ActionOrigin` in `domain`, a closed list, and `Mode::applies`.
- `ProcessMail` reads the mode through the new path.

## Non-goals

- Consuming the origins other than `ClaudeDecision`: each action's own
  issue calls `Mode::applies` with its origin (see "Left to other
  issues").
- Replaying `simulated` decisions when going active.
- A reset route back to `DRY_RUN` (Mailbot's `DELETE
  /api/settings/{name}`), a generic settings route, settings import.
- Any client screen or "Simulation" badge (after #77).

## Anti-goals

- Going active without the server having received an explicit
  confirmation.
- Falling back to active when the stored mode cannot be read.
- A `DRY_RUN` change in `.env` silently overriding a mode the user
  chose in the client.
- An action deciding by itself whether it runs in dry-run: the answer
  comes from `Mode::applies` only.
- An audit entry or an event for a `PUT` that changed nothing.

## Mailbot's behavior (reference)

From `legacy-reader` (paths in Mailbot; `M` = `app/main.py`, `W` =
`app/worker.py`, `C` = `app/config.py`).

- `DRY_RUN` (default `true`, `C:34`) is the start value. A value set in
  the dashboard is stored as an override in the `settings` pref and
  wins over `.env` (`M:60`, `M:1895-1915`); it is removed when set back
  equal to the `.env` value (`M:1904-1905`). `DELETE
  /api/settings/{name}` resets it (`M:1968-1974`).
- `PUT /api/settings` only checks the value is a bool (`C:226-235`).
  No server-side confirmation: the client alone asks
  (`static/settings.html:307-312`), when going active only.
- Audit: one `setting` row `modifié`, `changes {"dry_run": [before,
  after]}`, actor user, only when the value changed (`M:1912-1913`).
  Event `{"type": "settings"}`, published even when nothing changed
  (`M:1914`).
- Every site reads the global `settings.dry_run` when it acts, so a
  switch applies to the next mail without a restart.
- Switching to active replays nothing: `simulation` rows stay as they
  are (no code reads that status back).
- Sites, as the code does it (not as #23's text listed them):
  - Skipped in dry-run: Claude's decision (`W:720-721`, `W:742-743`,
    stored as `simulation`), lock mirroring towards the mailbox
    (`W:443`, `write=not dry_run`), the 90-day check's label writes for
    known categories (`W:1022-1024`), "Réétiqueter" / re-classification
    label write (`W:978`), the manual category change's label write
    (`W:926`, DB only).
  - Applied in dry-run (no check): rules (`W:666-675`), the confirmed
    spam purge (`W:607-637`), mute (`W:639-660`), rescue, trust,
    confirm spam, clear phishing (`M:2183-2184`), manual label sync
    (`W:1115-1119`), manual lock push (`W:1218-1221`). Sending and
    drafts are never gated (`M:906`).
  - A rule without a category inherits Claude's only when active
    (`W:670-671`).
- No Mailbot test covers the `dry_run` switch through the API.

## Approaches

How use cases read the mode at runtime:

- **A. Read the store at each run** (chosen). `SettingsRepository`
  gains `mode()`; an `EffectiveMode` use case returns the stored mode
  or the default from `DRY_RUN`, as `EffectiveLanguage` does for the
  language. One SQLite read per mail; a single source of truth; a
  second process (CLI) sees the change too.
- B. A shared value in `Deps` (`Arc` over a lock or a watch channel),
  updated by `SetMode`. Faster, but two sources of truth to keep in
  step, and only this process sees a change.
- C. Keep `Deps.mode` fixed and restart on change. Rejected: the
  point of the issue.

How `DRY_RUN` relates to the stored mode:

- **Default, and the stored value always wins once written** (chosen).
- Mailbot's: the override is removed when set equal to `DRY_RUN`.
  Rejected: going back to dry-run in the client would remove the row,
  and a later `DRY_RUN=false` in `.env` would then go active without
  any confirmation.
- `DRY_RUN` as a forced value. Rejected: with its default (`true`) the
  client could never go active.

## Decisions

### Kept from Mailbot

- `DRY_RUN` defaults to `true`; once the user chose a mode, it wins
  over `.env`.
- The decision is computed and stored in dry-run (`simulated`), so the
  user sees what would have happened.
- No replay of `simulated` decisions when going active: a decision may
  be stale, and a replay would move many mails at once without the
  user seeing them first. The status stays as history.
- One audit entry per real change, none for a no-op.
- The split of origins follows Mailbot's code, not #23's text.

### Changed from Mailbot

- **Server-side confirmation** to go active.
- **The origins are a closed list in `domain`**, decided in one place.
- **A manual category change writes the label in dry-run** (Mailbot
  wrote only the database, `W:926`): it is an explicit user action,
  and Mailbot's own help text says "your own actions and the rules
  always apply" (`C:101`).
- **The stored value is never dropped** when equal to `DRY_RUN` (see
  Approaches).
- **No event for a no-op**.
- **A dedicated route** instead of a generic `PUT /settings`.
- **The audit "before" is the effective mode**, never `null`: the
  stored mode, or the default when none is stored.

### Dropped

- The reset route (`DELETE`): switching back to dry-run is enough.
- Settings import.

## Design

### `domain` (`processing.rs`, where `Mode` lives)

- `Mode::applies(self, origin: ActionOrigin) -> bool`: `true` when
  `Active`, otherwise `origin.applies_in_dry_run()`.
  `Mode::applies_automatic_actions` is removed; its caller uses
  `applies(ActionOrigin::ClaudeDecision)`.
- `ActionOrigin`, a `coded_enum!` (codes in snake_case), and
  `ActionOrigin::applies_in_dry_run(self) -> bool`, an exhaustive
  `match` with no wildcard arm, so a new origin cannot compile without
  a decision:

  | Origin | In dry-run | Mailbot |
  |---|---|---|
  | `ClaudeDecision` | skipped | `W:720`, `W:742` |
  | `LockMirror` | skipped | `W:443` |
  | `LabelCheck` (90-day check label writes) | skipped | `W:1023` |
  | `Reclassify` (re-classification label write) | skipped | `W:978` |
  | `Rule` | applied | `W:666` |
  | `SpamPurge` | applied | `W:607` |
  | `Mute` | applied | `W:639` |
  | `Rescue` | applied | `W:888` |
  | `TrustSender` | applied | `W:905` |
  | `ConfirmSpam` | applied | `M:2183` |
  | `ClearPhishing` | applied | `M:2183` |
  | `LabelSync` (manual) | applied | `W:1115` |
  | `LockPush` (manual) | applied | `W:1218` |
  | `CategoryChange` (manual) | applied (changed) | `W:926` skipped |

  Sending and drafts are not mailbox sorting and are not in the list.

### `ports`

`SettingsRepository` gains:

```rust
async fn mode(&self) -> Result<Option<Mode>, RepositoryError>;

/// Stores `mode`. `default` is the mode in effect when none is stored,
/// used as the audit "before". Returns whether the effective mode
/// changed: the audit entry is written only then, the row always
/// unless it already holds `mode`.
async fn set_mode(
    &self,
    mode: Mode,
    default: Mode,
    at: DateTime<Utc>,
    audit: AuditEntry,
) -> Result<bool, RepositoryError>;
```

### `sqlite`

No migration: key `mode` in the `settings` table, value the mode's
code. `set_mode` in one write transaction, like `set_language`, reading
the stored value first:

- The row already holds `mode`: write nothing, return `false`.
- No row, and `mode` equals `default`: write the row only (no entry),
  return `false`. The effective mode does not change, so there is
  nothing to audit or announce, but the user's choice is now stored:
  a later `DRY_RUN` change in `.env` cannot override it (anti-goal).
- Otherwise (no row and `mode` differs from `default`, a row with the
  other mode, or a row with an unknown code): upsert, write the entry
  with `changes {"mode": [before, after]}`, return `true`. `before` is
  the stored code as text (an unknown code included), or `default`'s
  code when no row exists. An unreadable value is therefore always
  overwritten and audited.

`mode()` maps an unknown stored code to `corrupt("mode")`.

The in-memory fake (`InMemorySettings`) implements both with the same
three cases.

### `application`

- `Deps.mode` is renamed `Deps.default_mode: Mode` (doc: the mode when
  none is stored, from `DRY_RUN`).
- `settings::EffectiveMode::execute() -> Result<Mode,
  RepositoryError>`: stored or `default_mode`.
- `settings::GetMode` is not needed: the route uses `EffectiveMode`.
- `settings::SetMode::execute(&self, actor: &Actor, mode: Mode,
  confirmed: bool) -> Result<(), SetModeError>`:
  - `mode == Active && !confirmed` → `SetModeError::ConfirmationRequired`,
    nothing read or written. This holds even when already active: the
    rule is "asking for active needs the confirmation".
  - Otherwise builds `AuditEntry::new(now, actor, Resource::Setting,
    AuditAction::Updated).resource_id("mode")`, calls `set_mode` with
    `default_mode`, and publishes `Event::SettingsChanged` only when it
    returns `true`.
  - `SetModeError { ConfirmationRequired, Repository(RepositoryError) }`.
  - A stored value that cannot be read does not block the `PUT`: the
    write overwrites it, as for the language (see `sqlite`).
- `ProcessMail` reads the mode once per mail through `EffectiveMode`,
  at the start of `execute`, right after the "already known" check and
  before the provider fetch and any classifier call, so a read failure
  spends neither. The status uses `mode.applies(ActionOrigin::ClaudeDecision)`.
  A read error is returned through the existing repository error
  path: nothing is stored, no classifier call, no provider call (never
  a fallback to active). A switch during the classifier call applies
  from the next mail.

### `http` (`settings.rs`)

- `ModeDto { DryRun, Active }`, serde `snake_case`, `From` both ways.
- `ModeSettingDto { mode: ModeDto }`, `ModeUpdateDto { mode: ModeDto,
  #[serde(default)] confirm: bool }`.
- `GET /api/v1/settings/mode` → `200 ModeSettingDto` (effective
  mode). Operation id `get_mode`.
- `PUT /api/v1/settings/mode` → `200 ModeSettingDto` echoing the
  requested mode, which is the mode in effect after a successful
  `SetMode` (no second read). Operation id `set_mode`. `confirm` missing or false with
  `mode: active` → `409 confirmation_required` (new `ErrorCode`,
  `StatusCode::CONFLICT`).
- Bearer-protected (`CurrentDevice`), actor the device.
- `AppState` gains `effective_mode` and `set_mode`.
- SSE unchanged: `settings_changed` already exists.
- `api/openapi.json` regenerated in the same commit; the client's
  generated types too, and `client/src/lib/api/errors.ts` gets the
  `confirmation_required` message (en, fr). No screen.

### `app`

- `default_mode` from `Config::dry_run`.
- At startup, after the store opens: read the stored mode; when it is
  set and differs from `DRY_RUN`, log a `warn` saying the stored mode
  wins and how to change it (the client, or the API). Log the effective
  mode at `info` in place of the current `dry_run` log.
- When the stored mode cannot be read at startup, log a `warn` that
  mails will not be processed until a `PUT /api/v1/settings/mode`
  replaces it; the server still starts (the `PUT` is the way out).

## Tests

No network: in-memory fakes in `application` and `http`, a temporary
SQLite store in `sqlite`.

- `domain`: `applies_in_dry_run` for each origin, as in the table
  (each row a case); `Mode::Active.applies` true for every origin.
- `sqlite`: `mode()` is `None` on a fresh store; `set_mode` writes the
  row and one `setting`/`mode`/`updated` entry with `{"mode":
  ["dry_run", "active"]}` taken from `default` when nothing is stored;
  a `set_mode` equal to the effective mode writes neither row nor
  entry when the row already holds it; with no row, `set_mode` equal
  to `default` writes the row and no entry, and a later `mode()`
  returns it (so changing the default no longer changes the effective
  mode); an unknown stored code makes `mode()` fail, and `set_mode`
  overwrites it with an entry whose before is that code, also when the
  request equals `default`.
- `application`:
  - `EffectiveMode`: stored wins; default when none.
  - `SetMode`: active without confirmation → `ConfirmationRequired`,
    no write, no event (also when already active); active with
    confirmation → stored, one event; back to dry-run without
    confirmation → accepted; no-op (including the first explicit
  choice equal to the default) → no event; repository failure →
    error, no event.
  - `ProcessMail`: the same use case instance, mode switched in the
    store between two mails, without rebuilding it: the first is
    `simulated` with no provider call, the second is applied. A mode
    read failure stores nothing and calls neither the classifier nor
    the provider. Existing
    dry-run tests adapted to the stored or default mode.
- `http`: `GET` default and stored; `PUT` active with and without
  `confirm` (`409 confirmation_required`), back to dry-run; `PUT`
  publishes `settings_changed` once and writes the audit entry; a
  no-op publishes nothing; 401 without a token; the contract test's
  route list.
- `app`: `DRY_RUN` maps to `default_mode` (both values).

## Documentation

- README: the dry-run section (default from `DRY_RUN`, the stored mode
  wins once set, how to switch through the API, the confirmation, no
  replay, which actions still apply in dry-run).
- `.env.example` and the configuration spec's table: `DRY_RUN` is the
  default until a mode is stored.
- The process-mail spec: `Mode` lives in `processing.rs`, not
  `mode.rs`; `Deps.mode` is now `default_mode` read through
  `EffectiveMode`.

## Left to other issues

Each calls `mode.applies(origin)` and records `simulated` (or its own
equivalent) for what it skips:

- #44 rules: `Rule`, and a rule without a category inherits Claude's
  only when active (`W:670-671`).
- #42 mute: `Mute`. #48 purge: `SpamPurge`.
- Manual actions (their issues): `Rescue`, `TrustSender`,
  `ConfirmSpam`, `ClearPhishing`, `CategoryChange`, `LabelSync`,
  `LockPush`.
- #18 and the 90-day check: `LockMirror`, `LabelCheck`, `Reclassify`.
- The client "Simulation" badge and the confirmation dialog: after #77.
- A possible explicit job "apply the simulated decisions": a backlog
  issue, not planned in this step.

## Left to the builder

- Whether `ActionOrigin` stays in `processing.rs` or gets its own
  module.
- The exact wording of the startup `warn` and of the error message.

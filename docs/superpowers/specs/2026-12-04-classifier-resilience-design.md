# Classifier resilience and monthly budget

Issue: #21. Related: #19 (classifier port, 19a, and Claude API adapter,
19b), #12 (configuration), #22 (process a mail), #18 (sync loop), #20
(Claude Code CLI adapter), #26 (audit log), #71 (OpenAI-compatible
adapter), #50 and #31 (batches), #77 (client style).

## Intent

Make every call to the classifier safe to repeat and bounded in cost,
before anything calls it. An outage pauses classification instead of
hammering the service; a mail that makes the classifier fail for its
own reasons is indexed without AI and never sent or billed again; a
monthly budget stops paid classification once reached and warns at
80 %.

No worker exists yet. The resilience lives in one application service
that #22 (process a mail), #18 (sync), relabelling and the backfill
call instead of the port, so none of them re-implements it.

## Goals

- `ClassifierGate`: the only way the application calls the classifier.
  It checks the pause and the budget before the call, records the cost
  after it, pauses on service failures with a growing delay, and
  publishes the budget events.
- `MailFailures`: the per-mail failure counter (3 tries) for #22.
- The month's spend, exact, persisted, and the "warned" and "reached"
  marks, persisted so each event goes out once per month.
- `CLAUDE_BUDGET` in the configuration.
- `GET /api/v1/classifier/status` and a `classifier_budget` server-sent
  event, so a client can show the budget and the pause.

## Non-goals

- Calling the classifier from a mail flow, storing a classification or
  a "indexed without AI" reason: #22.
- A loop that retries deferred mails: #18 (the gate only says
  "paused until").
- Any client screen: after #77.
- Push notifications for the budget (ntfy): the event is there for
  them, the notifier comes later.
- Batches and their half price: #50, #31.
- Matching the Anthropic invoice (Usage and Cost API): see #19b's
  comment on #21; the hard-coded price table stays the source.

## Anti-goals

- Exceeding the budget by more than the calls already in flight when
  it is reached.
- Under-counting the spend: every cost the adapter returns is counted,
  refusals and rejected mails included.
- A pause that never ends, or that ends without a new call being tried.
- A failure mode where the classifier is called while paused.

## Mailbot reference

From `app/worker.py:57-61`, `:236-239`, `:296-329`, `:420-458`,
`:498-600`, `app/classifier.py:68-89`, `app/db.py:959-982`,
`app/claude_code.py:100-169`, `app/config.py:32`, `:149-153`, and
`tests/test_claude_resilience.py`, `tests/test_claude_code.py:108-166`,
`tests/test_privacy.py:129-140`:

- `Worker.classify` is the single choke point (sorting, relabel,
  backfill). In order: budget check, pause check (`ClaudeUnavailable`
  without a call), the call; a success resets the pause and the delay.
- On a service or unexpected error the pause grows: the delay is 1 min
  the first time, then doubles, capped at 30 min (1, 2, 4, 8, 16, 30,
  30…); `retry_at = now + delay`, or the error's own `retry_at` when it
  is later. That later end time does not change the delay used next
  time. A mail error does not pause.
- The pause, the delay and the per-mail counter live in memory, global
  to the worker; a restart clears them.
- Per mail (`process`): a service error defers the mail (not stored,
  not counted). A mail error indexes it without AI at once. An
  unexpected error counts against `(account, provider id)`; at 3 the
  mail is indexed without AI. The counter is only cleared at the limit.
- Budget: `CLAUDE_BUDGET`, integer dollars 0..1000, 0 = unlimited, API
  backend only. The spend is a float of dollars in the pref
  `claude_spend:YYYY-MM`, the month in the server's local time. A
  missing pref is re-seeded from the month's mail tokens priced with
  the *current* model. Checked before the call (`spend >= budget`),
  added after a successful call only: a refusal's tokens are not
  counted. Over budget, the mail is indexed without AI with the reason
  "Budget Claude du mois atteint (N $) : indexé sans IA"; the worker is
  not paused.
- A `{"type": "budget"}` bus event once per month, tracked in memory
  (re-sent after a restart); no client listens to it. The dashboard
  polls `spent_month` and `budget` and styles the line from 80 %.
- The config text says relabelling stays possible over budget; the
  code blocks it (relabel goes through `Worker.classify`).
- Not covered by Mailbot's tests: the doubling and its cap, the later
  `retry_at` rule, the monthly event, the month boundary.

## Approaches

Where the resilience lives, with no worker yet:

- A. A decorator implementing `Classifier` around the adapter. Every
  caller gets it for free, but "over budget" has no honest place in
  `ClassifierError`: either a variant no adapter produces, or an
  `Unavailable` that would defer the mail instead of indexing it.
- **B. An application service, `ClassifierGate` (chosen).** It calls
  the port and returns the outcome, or `Paused`, `OverBudget`, or the
  adapter's error. Callers see every case for what it is; the port is
  unchanged. `Deps` holds the gate instead of the raw classifier, so
  nothing bypasses it.
- C. Everything in #22's use case: relabelling and the backfill would
  have to redo it.

The per-mail counter cannot live in the gate (a `ClassifyRequest`
carries no mail identity): it is a separate `MailFailures`, used by
#22.

## Decisions

### Kept from Mailbot

- One pause for the backend, global, in memory: a restart clears it
  (the next call fails again and pauses again if the service is still
  down).
- Delay 1 min, doubling, capped at 30 min; the error's `retry_at` wins
  when later, without changing the delay sequence; a successful call
  resets the delay, and ends the pause only when its end has passed:
  a call sent before a `retry-after` that succeeds afterwards does not
  lift it (deviation found in review; Mailbot reset both).
- `Rejected`: no pause; #22 indexes the mail without AI at once.
- `Unavailable`: pause; the mail is not counted and is retried later
  (#18).
- `Failed`: pause, and counted against the mail; at the third failure
  #22 indexes it without AI. `MAX_MAIL_TRIES = 3`.
- `NoAnswer` (refused, truncated) is an answer: it resets the pause
  like a classification.
- Over budget: no call, the mail is indexed without AI (by #22); the
  gate does not pause.
- The budget is checked before the call, with no reservation and no
  cap on concurrency: calls that passed the check before the budget
  was reached may exceed it. Concurrency is bounded by the callers
  (#18's per-box concurrency).
- `CLAUDE_BUDGET`: integer dollars, 0..=1000, default 0 (unlimited).
- A missing API key (`Unavailable { detail: "anthropic_api_key_missing" }`,
  from #19b) pauses like any service error: the gate retries it every
  30 min at most, without a request (the adapter makes none).

### Changed from Mailbot

- Every cost returned is counted: `Classified`, `NoAnswer`, and
  `Rejected` with a usage (decided in #19a: those tokens were billed).
  Only a cost with `billing == Api` counts; a subscription (#20) never
  does, whatever its cost.
- The spend is an exact integer of nano-dollars (`Cost`), added
  atomically in SQLite, not a float.
- The month is the **UTC** month (`YYYY-MM`). Anthropic bills on UTC
  months as far as we know (not checked); it needs no time-zone
  configuration and is deterministic in tests. In France the month
  turns at 01:00 or 02:00 local time.
- The spend lives in its own table, the source of truth: no seeding
  from mail tokens (Mailbot priced the past with the current model).
- The "warned" (80 %) and "reached" marks are persisted per month: each
  event goes out once per month, restarts included.
- The budget applies to every call, relabelling included (Mailbot's
  code already did; its text said otherwise).
- The per-mail counter is also cleared when the mail is finally
  classified or rejected (Mailbot kept a stale entry).
- The budget applies to any backend that returns an API cost, not only
  to "the API engine": a local model (#71) returns no cost and is never
  limited.

### Dropped

- The 2 immediate retries inside one call (Mailbot's SDK,
  `max_retries=2`). A failure pauses at once; the first pause is 1 min
  and the mail is deferred, not lost. `application` would otherwise
  need a port to sleep. #21's text ("2 retries per call") is out of
  date: comment on the issue.
- The lazy seeding of the month's spend (above).
- Mailbot's French reason strings: #22 stores codes and the client
  translates (#62).

Already done elsewhere, despite #21's text: the 60 s timeout per call
and `MAX_BODY_CHARS` (#19b).

## Domain

- `Month`: a UTC year and month. `Month::of(DateTime<Utc>)`,
  `as_code()` → `"YYYY-MM"`, `from_code`.
- `Cost` (ports today) gets `checked_add` or `saturating_add`; if the
  arithmetic belongs in `domain`, move the type there and re-export it
  from `ports` (builder's choice, see Left to the builder).
- `Budget`: `Unlimited` or `Monthly(Cost)`, built from whole dollars
  `0..=1000` (`0` → `Unlimited`). `Budget::level(spent) ->
  BudgetLevel` with `BudgetLevel { Under, Warning, Reached }`:
  `Warning` from 80 % (`spent * 5 >= limit * 4`, integer arithmetic),
  `Reached` from 100 % (`spent >= limit`). `Unlimited` is always
  `Under`.
- `Backoff`: pure rule. `Backoff::MIN = 1 min`, `MAX = 30 min`;
  `next(previous: Option<TimeDelta>) -> TimeDelta`;
  `pause_end(now, delay, retry_at: Option<DateTime<Utc>>) ->
  DateTime<Utc>` = the later of `now + delay` and `retry_at`.
- `Event::ClassifierBudget(BudgetLevel)` (only `Warning` and `Reached`
  are published).

## Ports

`ClassifierSpendRepository` (`#[async_trait]`, `RepositoryError`):

- `spend(month) -> MonthSpend`: zero and no marks when the month has no
  row.
- `add(month, cost, at) -> MonthSpend`: one atomic statement; returns
  the new total and marks.
- `mark(month, level, at) -> bool`: sets `warned_at` or `reached_at` if
  unset; `true` when this call set it (the caller publishes only then).

`MonthSpend { spent: Cost, warned_at: Option<DateTime<Utc>>,
reached_at: Option<DateTime<Utc>> }`.

## Application

### `ClassifierGate`

Built in `app` from the classifier, the clock, the spend repository,
the event bus and the `Budget`. Holds, behind a `std::sync::Mutex`
never kept across an `.await`: `paused_until: Option<DateTime<Utc>>`,
`delay: Option<TimeDelta>`.

`classify(&self, request: &ClassifyRequest) -> Result<ClassifierOutcome,
GateError>`:

1. If `paused_until > now`: `Err(Paused { until })`, no call. When the
   pause has just ended, every waiting caller may call at once (no
   single probe call), as in Mailbot; the burst is bounded by the
   callers' concurrency. (Our call.)
2. If the budget is limited: read the month's spend; on `Reached`, set
   the mark (publish if new) and return `Err(OverBudget)`, no call. A
   storage error on the read returns `Err(Storage)`: the mail is
   deferred, the classifier is not called blind. A storage error on
   `mark` is logged and `OverBudget` is still returned (our call).
3. Call the classifier.
4. Record the cost, when there is one with `billing == Api` (outcome or
   `Rejected` usage): `add`, then for the level reached set the mark and
   publish `ClassifierBudget(level)` if new (both `Warning` and
   `Reached` can be set by one call). Only `Classified`, `NoAnswer` and
   `Rejected` carry a usage in the port; `Unavailable` and `Failed`
   carry none, so nothing is recorded for them. A storage error here is
   logged (`error`) and swallowed: the answer is valid and is returned; the
   spend is under-counted by that call. The spend is recorded even with
   an unlimited budget, for the status.
5. Pause state: `Ok` and `Rejected` reset `delay` and clear
   `paused_until` only when it is not in the future; `Unavailable` and
   `Failed` set `delay = Backoff::next(delay)` and `paused_until =` the
   later of the current end and `pause_end(now, delay, retry_at)`
   (`Failed` has no `retry_at`; `now` is read after the call), with a
   `warn` log (detail and end, never mail content).

The pause is checked again after the budget read (step 2), which
awaits: a pause set meanwhile stops the call. `mark` is called only
when the date it sets is still empty in the spend just read or added.
6. Return the outcome, or `Err(Classifier(error))`.

`GateError`: `Paused { until }`, `OverBudget`, `Classifier(ClassifierError)`,
`Storage(RepositoryError)`.

`paused_until(&self) -> Option<DateTime<Utc>>` (only when in the
future), for the status.

### `MailFailures<K>`

In memory, `K: Hash + Eq` (the mail key #22 picks). `record(key) ->
Verdict { Retry, GiveUp }` (`GiveUp` at the third failure, which also
clears the entry); `clear(key)` on success or rejection. Lost on
restart, as in Mailbot: a mail may get up to 3 more tries after one.

### `ClassifierStatus`

Use case returning `{ month, spent: Cost, budget: Budget, warned:
bool, reached: bool, paused_until }` from the repository and the gate.
Read only: the month is the clock's current UTC month, and a month
without a row reads as zero spend and no marks (no row is created).
`warned` and `reached` come from the current budget's level for the
spend (`Warning` or above, `Reached`), not from the stored marks: after
a restart with a higher or unlimited budget they follow it. The marks
only keep each event to one per month; a raised budget crossed again
the same month sends no new event.

### `Deps`

`classifier: Arc<dyn Classifier>` is replaced by `classifier:
Arc<ClassifierGate>`; every construction site (`app`, http tests) is
updated.

## Storage

Migration `0007_classifier_spend.sql`:

```sql
CREATE TABLE classifier_spend (
  month       TEXT PRIMARY KEY
              CHECK (month GLOB '[0-9][0-9][0-9][0-9]-[0-1][0-9]'),
  nanodollars INTEGER NOT NULL DEFAULT 0 CHECK (nanodollars >= 0),
  warned_at   TEXT,
  reached_at  TEXT,
  updated_at  TEXT NOT NULL
);
```

`add` is `INSERT … ON CONFLICT (month) DO UPDATE SET nanodollars =
nanodollars + excluded.nanodollars, updated_at = excluded.updated_at
RETURNING …`. A `Cost` above `i64::MAX` is refused with an error before
the statement (it cannot happen with real prices). Rows are kept
(a few bytes per month). Not the `settings` table: that one holds the
user's settings, audited, with `SettingsChanged`.

## Configuration

`CLAUDE_BUDGET`: integer `0..=1000` (whole US dollars per UTC month),
default `0` = unlimited. Parsed in `app/src/config.rs` like
`AUDIT_RETENTION_DAYS` (message "an integer from 0 to 1000"), added to
`KNOWN_VARIABLES`, the README Configuration table and `.env.example`.
Read once and passed down as a `Budget`.

## HTTP

| Route | Answer |
|---|---|
| `GET /classifier/status` | `200 ClassifierStatus` |

Under `/api/v1`, with the bearer token. DTO: `{"month": "2026-12",
"spent_nanodollars": 123, "budget_nanodollars": 5000000000 | null,
"warned": bool, "reached": bool, "paused_until": RFC 3339 | null}`.
Nano-dollar amounts stay below 2^53 for any budget allowed, so JSON
numbers are exact in the client.

Event DTO: `{"type": "classifier_budget", "level": "warning" |
"reached"}`, a hint to reload the status. `http::events::forward`
matches every `Event` variant without a wildcard, so the new variant is
added there. The audit log does not record budget events: they are not
changes made by an actor. `api/openapi.json`
regenerated in the same commit.

## Tests

No network, no real clock, no sleep: the gate compares `FixedClock`'s
time with its pause end.

- Domain: `Backoff::next` gives 1, 2, 4, 8, 16, 30, 30 min;
  `pause_end` takes the later of the two; `Budget` from 0, 1, 1000, and
  1001 refused; levels at 79.99 %, 80 %, 99.99 %, 100 % (exact
  nano-dollars); `Month::of` at `2026-12-31T23:59:59.999Z` and
  `2027-01-01T00:00:00Z`.
- Gate, with `ScriptedClassifier`, `FixedClock`, `RecordingBus` and an
  in-memory spend repository:
  - a classification records its cost; `NoAnswer` and `Rejected` with
    usage record theirs; `Rejected` without usage records nothing;
    subscription billing records nothing; a missing cost records
    nothing;
  - `Unavailable` pauses 1 min; a call during the pause returns
    `Paused` without reaching the classifier (`requests()` unchanged);
    after the pause, a new failure pauses 2 min, and so on to the 30 min
    cap;
  - `Unavailable { retry_at: +3 h }` pauses 3 h; the next failure
    after it pauses with the next delay of the sequence, not 3 h;
  - `Failed` pauses; `Rejected` does not;
  - a success after failures resets: the next failure pauses 1 min;
  - the missing-key `Unavailable` pauses (Mailbot-equivalent of
    `test_claude_resilience.py` step 3);
  - budget: below, crossing 80 % publishes `Warning` once, crossing
    100 % publishes `Reached` once, a call over budget returns
    `OverBudget` without calling the classifier
    (`test_claude_resilience.py` step 6); one call jumping from 70 % to
    110 % publishes both; a new month starts from zero and can warn
    again; a mark already set (restart) is not published again;
  - unlimited budget never refuses and still records the spend;
  - storage errors: on the read, `Storage` and no call; on the add, the
    outcome is returned.
- `MailFailures`: `Retry`, `Retry`, `GiveUp`; `clear` resets; keys are
  independent (`test_claude_resilience.py` step 4).
- SQLite: `add` on a new month and an existing one; two concurrent
  adds both counted; `mark` returns `true` once; the `CHECK`s; the
  migration in the schema tests.
- Config: unset, `0`, `1000`, `1001`, `-1`, `abc`.
- HTTP: the status route (limited and unlimited, paused and not), the
  event DTO through `forward`, the contract.

## Documentation

README Configuration table and `.env.example` (`CLAUDE_BUDGET`); the
API documentation of the status route and the event; a comment on #21
for the dropped retries and the parts already done in #19b; a comment
on #22 and #18 on how to use `ClassifierGate` and `MailFailures`.

## Left to the builder

- Module and file names; whether `Cost` moves to `domain`.
- The `Hash` key type of `MailFailures` (generic is fine until #22).
- How two concurrent failures combine (each doubling the delay, as in
  Mailbot, is acceptable).
- Log wording.

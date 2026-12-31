# One-time codes, server Implementation Plan

**Goal:** the server finds the one-time code of a mail before Claude is asked,
and gives it to the clients for 15 minutes.

**Architecture:** a pure function in `domain` finds the code. `ProcessMail`
calls it right after `fetch` and keeps the result in memory (`ReceivedCodes`,
in `Deps`); once the mail is stored, the code points to it. `ListCodes` leaves
out what the stored mail no longer allows. A watch, in `SyncRuntime`, shortens
the wait of the sync loop.

**Spec:** [One-time codes](../specs/2026-12-31-one-time-codes-design.md)

Executed in the session, tests first. The screen gets its own plan.

- [x] **1. `domain/src/one_time_code.rs`**: `OneTimeCode` (`as_str`, hidden
  `Debug`), `one_time_code(subject: &str, body: &str) -> Option<OneTimeCode>`,
  a table of invented mails for each form, exclusion and choice of the spec.
- [x] **2. `application/src/codes/`**: `ReceivedCodes` (`keep`, `stored`,
  `CODES_MAX = 20`, `CODE_TTL` of 15 minutes), `ListCodes`,
  `Deps::codes`, `Event::CodesChanged`; `ProcessMail` keeps the code before
  the judgment and points it to the stored mail.
- [x] **3. Watch**: `SyncRuntime::watch(until)`, `WatchMail` (90 seconds, wakes
  the loop when the next cycle is more than 15 seconds away), the wait of
  `app/src/sync.rs` cut to 15 seconds while watched.
- [x] **4. `http`**: `GET /api/v1/codes`, `POST /api/v1/sync/watch`, the
  `codes_changed` event; contract, client types and event list, README.

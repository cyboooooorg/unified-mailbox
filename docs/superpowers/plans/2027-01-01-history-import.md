# History import Implementation Plan

**Goal:** each account of Settings can import its history, and says where the
import stands.

**Architecture:** a pure function turns `AccountDto.history` and the running job
into words. `AccountsSection.svelte` shows them under a checkbox. The settings
page already follows the jobs and `accounts_changed`, which the server sends
when a pass starts and ends: nothing new to follow.

**Tech stack:** Svelte, Paraglide, Vitest, Playwright. No server change.

**Spec:** [Sync controls](../specs/2026-12-31-sync-controls-design.md),
"History import, on the row of each account".

Executed in the session, tests first.

## Review focus

- A box pressed twice quickly: the last press wins.
- A change that the server refuses: the box goes back.
- A switch turned off while a pass runs, which stops at its next checkpoint.
- A pass that runs while its job is not known yet, or has no total.
- An error code unknown to the client; an error left from before the switch was
  turned off.

## Tasks

- [x] **1. `client/src/lib/i18n/history.ts`**:
  `historyStatus(account, job, now): { text: string | null; error: string | null }`.
  Tests: under way with and without a total, stopping, each error code and an
  unknown one, the next pass to come, due, and off; both languages.
- [x] **2. `client/src/lib/settings/AccountsSection.svelte`**: props `jobs` and
  `onhistory: () => Promise<unknown>`; the checkbox of each account, its state,
  one note for all. Tests: the body sent, a refusal, a cut, an account gone, two
  quick presses, the group named after the account. `job-kind.ts` labels
  `history_index`.
- [x] **3. Settings page**: passes the running jobs, loads the accounts after a
  change. Test: the progress from a `job` event.
- [x] **4. `client/e2e/history.test.ts`**, with its own `serve()`: on, progress,
  end, reload, off; 320 px and text twice as large, 44 px to a finger.
- [x] **5. `client/src/lib/sync/resync.svelte.ts`**: the test left out of #315,
  a device without storage.
- [x] **6. `client/README.md`**, the trial on the real server, `mise run ci`, the
  reviews, the captures.

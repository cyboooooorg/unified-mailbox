# Sync controls Implementation Plan

**Goal:** Settings gets a "Sync" section that pauses, resumes and resyncs, and
Home links to it.

**Architecture:** `lib/sync/resync.ts` follows the last resync job, as
`lib/accounts/removals.ts` follows the removals. Pure functions turn its
counters and each `prune` into texts. `SyncSection.svelte` shows them; the
settings page loads and reloads.

**Tech stack:** Svelte, Paraglide, Vitest, Playwright. No server change.

**Spec:** [Sync controls](../specs/2026-12-31-sync-controls-design.md),
"Section Sync". The history gets its own plan.

Executed in the session, tests first, one commit per task.

## Review focus

- A pause changed on another device while the section shows.
- A resync that waits for the resume: it must not look stuck.
- Missing mails that changed between the page and the dialog.
- A job of an earlier resync that ends after a newer one started.
- A server that forgot the job, or a counter unknown to the client.

## Tasks

- [ ] **1. `client/src/lib/accounts/prune.ts`**:
  `pruneState(account): 'none' | 'skipped' | 'suspended' | 'confirmed'`.
  Tests: each status, `null`, `accepted` under, equal to and over `missing`.
- [ ] **2. `client/src/lib/i18n/resync.ts`**:
  `resyncResult(job): { groups: { title: string; items: string[] }[]; warnings: string[] }`.
  Tests: each counter of the spec in its group, zeros and unknown names left
  out, no number for a mailbox read in part, `failed` accounts, both languages.
- [ ] **3. `client/src/lib/sync/resync.ts` and `resync.svelte.ts`**:
  `createResync({ fetchJob, onChange, stored })` with `apply(job)`,
  `running(jobs)`, `start(id)`, `refresh()`; `resync.job` is the newest known.
  The id is kept in `localStorage`. Tests: an older job never replaces a newer
  one, a job gone is forgotten, `refresh` after a cut, another kind ignored.
- [ ] **4. `client/src/lib/settings/SyncSection.svelte`**, in the settings page
  after Accounts, with the `#sync` anchor; `status/handlers.ts` reloads the
  sync on `sync_changed` and the accounts when a resync ends; label of the
  `resync` job kind. Tests: pause and resume, a refusal, each state of the
  progress and of `prune`, both dialogs, the accounts loaded again on opening,
  the bodies posted.
- [ ] **5. Home**: `sentence.ts` moves `paused` to `toDo` and adds
  `{ kind: 'prune', email }`; both link to `/settings#sync`.
- [ ] **6. `client/e2e/sync.test.ts`**, with its own `serve()`: pause from Home
  to Settings and back, the resync to its result, the confirmation; 320 px and
  text twice as large, 44 px to a finger, no CSP violation.
- [ ] **7. Documentation** in `client/README.md`, captures to the user, the real
  server, `mise run ci`, reviews.

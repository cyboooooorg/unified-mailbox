# One-time codes, Home Implementation Plan

**Goal:** Home shows the one-time codes just received, each with a button that
copies it.

**Architecture:** `codes.svelte.ts` loads the codes, keeps them right with the
event stream, lets each go at its end and sends the watch. `Codes.svelte` shows
them above the rest of Home, which loads apart and does not change.

**Spec:** [One-time codes](../specs/2026-12-31-one-time-codes-design.md),
"On Home" and "Seeing the mail sooner".

Executed in the session, tests first. The server part is in place.

- [x] **1. `client/src/lib/home/codes.svelte.ts`**: `createCodes(client)`; a load
  at the start, on `codes_changed` at once, on `mails_changed` and
  `accounts_changed` grouped, on a connection and on the return to the page.
  The end of a code follows the server's clock (`Date` of the answer). A failed
  load keeps what is shown and is tried again within a minute.
  `POST /api/v1/sync/watch` at the start and every minute while the page shows.
- [x] **2. `client/src/lib/home/Codes.svelte`**, in `routes/+page.svelte`: the
  code, the sender with the domain, the hour, the link to the mail, "Copy" then
  "Copied", the selection when the browser refuses, the announcement of a code
  that comes later.
- [x] **3. `client/e2e`**: the fake server's codes; the block at 320 px and with
  text twice as large, 44 px to a finger, the copy in the three browsers.
- [ ] **4. Documentation** in `client/README.md`, captures to the user, checks,
  reviews, the real server.

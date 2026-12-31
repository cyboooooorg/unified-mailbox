# Simulation badge and switch to active mode: design

Issue: #203. Server side: `2026-12-08-dry-run-design.md` (#23). Places:
`2026-12-24-ui-style-design.md`.

## Goal

The user always sees that the server only simulates, and can switch to the
active mode, and back, knowing what changes. No server change.

## Approaches

- **A, chosen by the owner: two explained choices**, "Simulation" and
  "Active", each with a sentence that says what it does.
- B: a "Simulation mode" switch, as in Mailbot. More compact, but it has to be
  turned off for the sorting to act, which reads backwards.

## The badge

- Shown in simulation only. The active mode is the normal state: it shows
  nothing. Nothing either while the mode is not known.
- From 600 px: next to the app's name. Under 600 px: in a strip at the top of
  every screen, an open mail included. The strip scrolls away with the page: a
  phone's screen is short, and lists and mails have their own bar that stays.
- It is a link to `/settings#sorting` (Mailbot's could not be pressed).

## The setting

Settings, section "Sorting", between Accounts and Tags:

- **Simulation**: "Claude sorts the mails without touching your mailboxes. What
  you ask for yourself still applies."
- **Active**: "Claude tags and files the mails in your mailboxes."

Going active asks first, in a dialog. Cancel has the focus, and gives the choice
back to Simulation; nothing is sent before the confirmation. The dialog says:

- what Claude may do to the next mails: put its tags on them, send spam and
  phishing to the junk, archive the mails of the tags chosen on the server
  (`ARCHIVE_CATEGORIES`), take the mails of trusted senders out of the junk;
- that the mails already sorted in simulation are not moved (#109), but may get
  their tag: a resync gives its label back to any mail that has a category and
  no label;
- that Claude deletes nothing for good, but that a mailbox may empty its junk by
  itself, as Gmail and Outlook do.

Cancel, Escape or a press outside always means simulation: when the server is
already being told to go active, the change back follows.

Going back to simulation asks nothing: it only stops actions. The message then
says that what is under way may still end (a sync pass keeps the mode it started
with), and that the mails already moved stay where they are.

A refused or failed change leaves the mode as it was and says so: in the dialog
when it is open, else in the section.

When the mode was never read, the section says so and offers both choices with
none selected: storing one is the way out of a stored mode the server cannot
read.

## Keeping it right

One store for the app (`client/src/lib/mode/mode.svelte.ts`), started by the
layout with the session, as the count of unread mails. It reads
`GET /settings/mode` at the start, at each connection of the event stream and at
each `settings_changed`, so a change made on another device shows here. A read
that fails keeps the last known mode. Unpairing forgets it.

## Not here

- Applying the simulated decisions once active: #109.
- Changing the spam threshold or the archived tags from the client: they are
  server configuration.

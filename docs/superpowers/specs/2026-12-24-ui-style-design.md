# Client visual style and UI kit

Issue: #77. Related: #5 (phase 3), #78 (CSP and the `style` attribute),
the component tests (#79), #193 (accounts), #34 (dashboard), #35 (inbox),
the reader (#36), #38 (search operators), #40 to #43 (actions), #58 (iOS
and Android).

Mockup: [assets/2026-12-24-ui-style-mockup.html](assets/2026-12-24-ui-style-mockup.html).
Open it in a browser: it is clickable, shows the computer and phone
layouts side by side, and holds invented mail only. Its interface text is
in French, the owner's language. It falls back to a system font. It is a
throwaway: copy its look, not its code. Where it and this document
differ, this document wins.

## Intent

The owner opens the app two or three times a day, on a computer and on a
phone equally, to check whether something important arrived, and now and
then to fetch an expected mail such as a one-time code. Sorting is
expected to be automatic. So the app is for checking, not for processing
a mailbox by hand: it answers "is there anything important?" first, and
keeps the rest reachable and verifiable.

The owner finds Gmail complicated and wants an intuitive, logical
interface, with themes that are easy to change.

## Goals

- One look, decided before the first screen, that every phase 3 screen
  follows.
- The same information and the same components on computer and phone.
- Light and dark modes, and three colour palettes, chosen in the app.
- A component base that works with Svelte 5, Capacitor, the strict CSP
  and assistive technology.

## Non-goals

- Building the screens: each has its own issue. This document fixes what
  they share and the shape of Home, the inbox and the reader.
- Replying and composing (a later phase).
- Imitating iOS or Material: the app has one look everywhere.
- User-made palettes.

## Anti-goals

- A thing that moves: an action or a fact that changes place between
  mails, palettes or densities.
- A mail list whose content cannot be explained by what is on screen.
- An icon alone for an action nobody can guess.
- Weakening the CSP for a component.

## Approaches

### Direction

- **A, a ledger.** A ruled table in time order, fixed columns. Best for
  verifying; the plainest.
- **B, trays.** One box per tag with its count. Shows everything at
  once, spam included, and a recent mail must be looked for by tag.
- **C, essentials.** One sentence says what needs attention, then only
  those mails. Airy, black and white, one yellow highlighter.
- **Chosen by the owner: C's Home and colours, A's "Sorted without you"
  section on Home, and A's reader.** The other looks survive as palettes.

### Component base

- **Native elements only.** No dependency, but keyboard navigation in
  menus and their placement are ours to write. CSS anchor positioning is
  complete only from iOS 27
  ([caniuse](https://caniuse.com/css-anchor-positioning)), while
  Capacitor supports iOS 16
  ([Capacitor](https://capacitorjs.com/docs/ios)).
- **Bits UI with our own CSS (chosen by the owner).** Unstyled
  components for Svelte 5
  ([Bits UI](https://bits-ui.com/docs/getting-started)): it brings
  focus, keyboard and ARIA behaviour, we bring the look.
- **A styled kit** (shadcn-svelte, Skeleton, Flowbite Svelte). All
  require Tailwind, and bring a look to undo.

Ruled out: Melt UI announces breaking changes until its 1.0
([Melt UI](https://next.melt-ui.com/guides/installation)); Ionic has no
official Svelte integration
([Ionic](https://ionicframework.com/docs)). Ark UI is comparable to Bits
UI; its Svelte documentation could not be read (404), so it stays the
fallback.

### Styles

- **Plain CSS in component `<style>` blocks, with CSS variables for the
  tokens (chosen).** What the client does already. A theme is a set of
  variables, and the user's tag colours are one more variable.
- **Tailwind CSS.** Builds a static file, so the CSP allows it, but adds
  a second vocabulary for a small set of components.

### The CSP and the `style` attribute (#78)

- **Allow SvelteKit's one attribute by its hash (chosen):**
  `style-src-attr 'unsafe-hashes' 'sha256-…'`.
- **`style-src-attr 'unsafe-inline'`.** Allows every style attribute;
  nothing needs that. One consequence for #36: a `srcdoc` iframe inherits
  the page's policy, which would block the inline styles of HTML mail. The
  reader's iframe therefore loads a document served with its own policy
  (the signed URL option of #36), not a plain `srcdoc`.
- **Keep the error.** It hides real errors in the console.

## What was checked

A throwaway build (Svelte 5.63.0, Bits UI 2.24.3, `@lucide/svelte`
1.96.0) was loaded in headless Chromium under `default-src 'self'`,
counting `securitypolicyviolation` events:

| Tried | Violations |
| --- | --- |
| Bits UI dialog, dropdown menu, popover, select, tooltip, toggle group | 0 |
| Native `<dialog>`, Lucide icon | 0 |
| `style:--t={value}`, `style={value}`, `transition:fade` | 0 |
| A literal `style="color:red"` in a template | 1, blocked |

A second page confirmed the hash: the hashed attribute applied, another
`style` attribute and an injected `<style>` stayed blocked.

Checked while building the foundations (#201), in Playwright's Chromium,
Firefox and WebKit on Linux, under the app's own policy
(`client/e2e/ui-csp.test.ts`):

- dialog, menu, panel, tooltip and message: no violation;
- the tooltip's position: next to its button. The top left corner of the
  first trial was not seen again;
- closing a dialog: the page scrolls and answers again. Bits UI's scroll
  lock had a CSP bug
  ([#1995](https://github.com/huntabyte/bits-ui/issues/1995)), fixed
  since its version 2.19.3.

Still not checked: Safari itself on macOS and iOS, the iOS and Android
web views (#58), and engines as old as iOS 16.

## Design

### Tokens

Defined once, in a global stylesheet, on `:root`, by `data-palette`
(`highlighter`, `ledger`, `indigo`), `data-mode` (`light`, `dark`) and
`data-density` (`airy`, `compact`). A component uses the variables only,
never a literal colour.

| Token | Use |
| --- | --- |
| `--bg`, `--ink`, `--mute` | Page, main text, secondary text |
| `--line` | Separators, and frames that are not controls |
| `--accent`, `--on-accent` | Main button, filter the user added, focus ring |
| `--sel` | Selected or hovered row |
| `--hl`, `--on-hl` | The highlighter: at most the headline figure and the one-time code |
| `--danger` | Phishing, and nothing else |

| Palette, mode | `--bg` | `--ink` | `--mute` | `--line` | `--accent` | `--on-accent` | `--sel` | `--hl` | `--on-hl` | `--danger` |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| Highlighter, light | `#ffffff` | `#17171a` | `#62626b` | `#e4e4e8` | `#17171a` | `#ffffff` | `#f2f2f5` | `#ffe14d` | `#17171a` | `#9b1c1c` |
| Highlighter, dark | `#17171a` | `#f2f2f5` | `#a5a5af` | `#303036` | `#f2f2f5` | `#17171a` | `#26262b` | `#ffe14d` | `#17171a` | `#ff7a70` |
| Ledger, light | `#ffffff` | `#13201b` | `#52635b` | `#d3ddd8` | `#0a6a4c` | `#ffffff` | `#eaf4ef` | `#b9ead2` | `#0b2a1e` | `#9b1c1c` |
| Ledger, dark | `#101614` | `#e6eeea` | `#9aaca3` | `#2a3631` | `#5fcba2` | `#08130f` | `#1b2c25` | `#7fdcb7` | `#08130f` | `#ff7a70` |
| Indigo, light | `#ffffff` | `#1a2140` | `#58607f` | `#d9deec` | `#3b4cc8` | `#ffffff` | `#eef0fc` | `#ccd3ff` | `#1a2140` | `#9b1c1c` |
| Indigo, dark | `#14172c` | `#e8ebfa` | `#a2aac9` | `#2d3458` | `#a0acff` | `#12152a` | `#242a50` | `#b4bdff` | `#12152a` | `#ff7a70` |

Every text pair above reaches at least 5.4:1 (WCAG AA asks 4.5:1).
`--line` and `--sel` are too faint to be the only sign of a control or
of its state: the borders of controls use `--mute` (#249). These are the
fields, the checkboxes, the quiet button, the choices of a `RadioGroup`
that are not selected, the two starting chips and the tags of Home. The
focus ring is `--accent`, and `--on-hl` on the highlighter, where
`--accent` would not show in dark mode.

Three more variables have no colour of a palette: `--shadow`, `--scrim`
(what dims the page behind a dialog or a sheet) and `--row-y`, the space
above and below a list row (`0.75rem` airy, `0.375rem` compact).

`--danger` (#252) marks phishing only: the border and the icon of the
reader's warning, the icon and the label in a list row, and the icon
alone of Home's phishing line, whose text stays in `--ink`. Errors and
the other warnings keep their usual colour, so that a fraud stands out
from an incident. The words and the icon stay: the colour is never the
only sign. It has the hue of the default Spam dot (`#c92a2a`), but is
darker in light mode and lighter in dark mode. A crimson and a rust were
considered: the first drew near the default Promotions pink in dark
mode, the second near the orange of Important.

A tag's colour is chosen by the user, so it is never a text colour nor
the only sign: it fills a dot, next to the tag's name in `--mute`, or in
Statistics a bar under the name (#253). It is set with
`style:--tag={color}`.

Spacing (gaps, margins, paddings) goes in steps of 4 px, or of 2 px where
4 is too coarse (6, 10, 14, 18 px): never an odd or a fractional number
of pixels (#249).

Shape: 6 px corners, hairline separators, no card around a mail. Only
what floats (menu, panel, message) has a shadow.

### Modes, palettes and density

- Settings, Appearance: mode (light, dark, same as the device, shown as
  "Auto"), palette, density, and the width of the list beside an open mail
  ([mail reader](2026-12-27-mail-reader-design.md)). The choices of a setting share one line, in
  equal columns, on a phone too. Defaults: same as the device, Highlighter, airy.
- On a computer, an icon in the top bar also switches light and dark.
- A palette or a mode changes colours only.
- Compact hides the summary in the list and tightens rows; it changes no
  target below the sizes given under Icons and buttons.
- Kept per device, in `localStorage`, not on the server: a phone and a
  computer may differ.
- Applied before the first paint by a small same-origin script loaded
  from `<head>` (`static/theme.js`), since the CSP allows no unhashed
  inline script. It resolves "same as the device" with
  `prefers-color-scheme`, follows its changes, and sets `color-scheme`
  and the `theme-color` meta tag. CSS `light-dark()` is not used: the
  oldest supported iOS lacks it.

### Typography

Schibsted Grotesk, variable, served by the app from the
`@fontsource-variable/schibsted-grotesk` package (`font-src` falls back
to `'self'`), with `system-ui, sans-serif` behind it.

| Role | Size and weight |
| --- | --- |
| Home sentence | 42 px computer, 33 px phone (30 px compact on a computer), 750 |
| Mail subject in the reader | 30 px computer, 26 px phone, 700 |
| One-time code on Home | 32 px, 700 |
| Mail body | 16 px, line height 1.6, at most 74 characters wide |
| Interface and list | 15 px |
| Secondary (tag, count) | 13 px, the smallest size used |

Three bold weights, no other (#249):

- 600 for controls and labels: a button, the label of a field, the
  current page in the navigation, the chosen option, a state in a list
  row;
- 700 for titles, for what is unread, such as the senders listed on
  Home, and for a figure or a name that stands out in its line (`<b>`,
  `<strong>`);
- 750 for the sentence of Home alone.

Sizes are written in `rem`, so the reader's own text size applies.
Unread is bold plus the "unread" state for assistive technology.

### Icons and buttons

- Lucide, from `@lucide/svelte` (ISC licence), imported one by one,
  19 px, or 15 px when it goes with a word inside a line: a state in a
  list row, whether the sender is verified, the cross of a chip, the
  arrow of a tag (#249).
- An action used often is an icon button: 38 px on a computer, 44 px on a
  phone. It always has an accessible name, and a tooltip on a computer.
- Buttons, fields, navigation and menu items are at least as tall as an
  icon button. On a phone, the text buttons of an open mail (above it,
  and in its list of links) look smaller (32 px), as the filter chips do, and
  still catch a finger on 44 px.
- A field is written in 16 px on a phone: Safari on iOS zooms the page
  when a smaller one takes the focus.
- Text stays on navigation, on rare actions (in the menus), and on the
  main button of a form or dialog.
- A toggle (lock) shows its state with `aria-pressed` and another icon
  (closed or open lock), not by a background alone.

### Components

`client/src/lib/ui/`. Bits UI only for what is hard: menu, popover,
dialog, tooltip. The rest is ours: icon button, button, search field,
filter chip, tag, checkbox, mail row, message with undo. Screens import
from `lib/ui`, never from Bits UI, so the library can be replaced in one
place.

One component, `Panel`, shows menus and filters: a popover next to its
button on a wide screen, a sheet rising from the bottom on a narrow one.

### Layout

Two breakpoints on the available width, 600 px and 900 px. The same
markup serves every width.

```text
Computer                                    Phone
+----------------------------------------+  +----------------+
| Unified Mailbox  Home Inbox Settings  ☾ |  | [search]       |
+---------------+------------------------+  | Inbox      ⚙ ☑ |
| Inbox     ⚙ ☑ | ▣ ✉ 🔒 🕓 🗑 …            |  | mail           |
| [search]      | Subject                |  | mail           |
| mail          | From / Received / ...  |  |                |
| mail          | body                   |  +----------------+
|               |                        |  | Home Inbox Set.|
+---------------+------------------------+  +----------------+
```

- Computer: navigation on top; the inbox shows the list and the mail
  side by side.
- Phone: navigation at the bottom. An open mail replaces the list; its
  actions replace the navigation at the bottom, and a back button is at
  the top. Back returns to the same place in the list.
- The layout honours the safe areas (`env(safe-area-inset-*)`,
  `viewport-fit=cover`).
- Between 600 px and 900 px, two panes would be cramped: one pane, as on
  the phone, with the navigation on top and the open mail's actions above
  the mail, as on the computer.

### Home (#34)

From top to bottom:

1. A one-time code just received, with a copy button (see Left to other
   issues).
2. Warnings, only when there is something to say, in one frame (#250):
   - First, one line each, those that ask for an action: an account to
     connect again, mails that look like phishing, the only ones whose
     icon is in `--danger`, the sync pause, and mails gone from a mailbox
     that wait for a confirmation (#259, #130).
   - Then one line, with an information icon, that gathers the others:
     "1 account out of reach, 12 mails waiting, 3 mails not sorted". It opens in place on the full sentence of each, with its
     link. A single one is written in full, with nothing to open.
   - The mails that the sentence already says are waiting are not told
     again: only the end of Claude's pause is.
3. The sentence: "2 mails need your attention.", or "Nothing needs your
   attention.". The second is never said while mails wait to be sorted:
   the sentence then says so.
4. Those mails: sender, time, summary. A mail flagged as phishing is
   never among them, whatever its tag.
5. "8 mails to read when you want".
6. "Sorted without you": the total and one count per tag.

A count opens the inbox with chips for exactly what was counted: scope,
tags, unread, period. The list must show the number that was clicked.

The unread count goes in the tab title. The rest of #34 (unread per
account, chart, spam detected, cost, Claude Code usage, top senders with
their actions, include-hidden toggle) goes to a Statistics page, linked
from the end of Home. Both are #34's work, in two pull requests if needed;
the link comes with the page. Junk to review is the inbox opened on the
junk folder.

### Settings

One page of sections, each arriving with its issue: Appearance and
Language (the existing picker), Accounts (#193, with history
indexing, #172), Sync (pause #259, full resync #130), Sorting (simulation or
active mode, #203), Tags (#90), Devices,
System status (server health, running jobs, event stream),
and Audit log (#95). Devices and System status hold what the status page
at `/` shows today.

### Inbox, search and filters (#35, #38)

- One list, all accounts, newest first. A row: sender, time, subject,
  tag, summary, and a lock when locked. On a computer, hovering or
  focusing a row shows archive, read and lock.
- A mail flagged as phishing shows a "Phishing" label with a warning icon,
  both in `--danger`, instead of its tag. A mail not sorted yet shows
  "Not sorted" and the start of its text instead of the summary.
- One search field, and one Filters button that opens the panel: state
  (unread, locked, to reply, waiting for a reply, snoozed, muted, missing
  from the mailbox), tag (including none), account, date, folder. The
  panel's button says how many mails match.
- A typed operator (`from:agency`, then Enter) and a click in the panel
  do the same thing: they add a chip under the field. Chips are the only
  filter state, so the screen always explains the list. They are kept in
  the URL.
- Two chips are there from the start, and removable like the others:
  - **Inbox**, the scope. Removing it, or typing a search, turns it into
    "Everywhere": every folder, the user's own included, except trash,
    sent and junk, which are chosen in the panel. A filter other than the
    folder never changes the scope.
  - **Spam hidden**, the "hide spam" toggle of #35. It hides mails tagged
    spam or flagged as phishing, which stay in the inbox in simulation
    mode, under the confidence threshold or from a known sender. It goes
    away when spam or the junk folder is asked for.
- The fill of a chip says that the user chose it (#251). The two starting
  chips are outlined in `--mute`, with their cross. "Everywhere", which
  has no cross, is plain text in `--mute`.
- Tags, accounts, folders and senders widen within their group (or);
  everything else narrows (and).
- Selecting: a button shows checkboxes, and the top of the list becomes
  the action bar with the number selected.
- An empty result says so and suggests removing a filter.
- On a computer the pane can be resized, and its width is kept per
  device.

### Reader (#36)

A fixed table of facts, always in the same order, then the mail:
From (name and address, always both, and whether DMARC authenticated the
sender), Received (time and account), Filed under (tag, which opens the
choice of another tag), Why (the classifier's reason), Summary. A Lock
line is added when the mail is locked, saying what the lock does. A mail
not sorted yet says so under Filed under, without Why and Summary.

A mail flagged as phishing has a warning above the facts, its border and
icon in `--danger`, with an action to remove the flag (#43).

An open mail is marked as read after 1.5 s.

Mail content stays in the sandboxed iframe of #36. It keeps its own
colours on a white background in every mode; plain text follows the
theme.

### Actions (#40 to #43)

| Place | Actions |
| --- | --- |
| Icon buttons, in this order | Archive, read or unread, lock, snooze, trash |
| "…" menu | Move to inbox, spam or not spam, confirm spam (the mail stays in the junk), phishing or not, change tag, always accept the sender, mute the conversation, leave out of statistics |
| Selection | Archive, read or unread, lock, trash, and in its "…" menu: move to inbox, spam, confirm spam, snooze |

- An action that can be undone applies at once and shows a message with
  Undo for 8 seconds (Mailbot's delay). One that cannot, asks first. The
  time stops while the pointer or the focus is on the message.
- An action that does not apply to a mail is disabled, in the menu as
  among the icon buttons: nothing moves from one mail to another.

### Accessibility

- WCAG 2.2 AA. Everything works with the keyboard, with a visible focus
  ring (`--accent`, 2 px).
- Mailbot's shortcuts come with #35.
- Messages and results counts are announced (`role="status"`).
- `prefers-reduced-motion` removes the transitions.

### CSP (#78)

- `kit.csp` gains `style-src-attr` with `'unsafe-hashes'` and the hash of
  the `style` attribute of SvelteKit's announcer.
- `check-csp.mjs` fails if `style-src-attr` holds `'unsafe-inline'`, or
  if the hash no longer matches the attribute in the build, which an
  update of SvelteKit may change.
- The copy of the announcer's rules in `+layout.svelte` is removed.
- No literal `style="…"` in a template: `style:` directives only. Lint or
  test it.

## Order of work

The plan that follows this document covers step 1 only. Each other step
gets its own spec, server routes included: no mail route exists yet.

A control is shown only once it works. The navigation lists the screens
that exist; the search field comes with #38, and each action with its
issue (#40 to #43), in the place fixed here. #35 brings the Filters panel,
the chips and read or unread. Marking as read after 1.5 s comes with the
reader (#36). During steps 1 and 2, `/` opens Settings.

1. **Foundations** (#201), with #78 and #79: tokens, `theme.js`,
   font, icons, the navigation, `lib/ui`, the Appearance settings, and the
   two existing screens moved to them. #79 goes here because these are the
   first components worth testing. Browser mode is advised: focus,
   placement and the CSP need a real browser.
2. **#193, accounts.** Its routes exist, so it needs no new server work;
   it tries the forms, dialogs and errors, and gives the app its mail.
   It needs #104 (`accounts_changed` in the client's known events).
3. **#35, inbox.** Brings the mail list API and its events, and the mail
   row. #118 is decided with it.
4. **#36, reader.** Fills the second pane.
5. **#34, Home.** Last, because it reuses the mail row, the filters and
   the counts. Between steps 3 and 5, `/` opens the inbox.

Search operators (#38) and actions (#40 to #43) follow.

## Left to other issues

- **One-time codes.** Finding the code in a mail, and the block on Home:
  [their own spec](2026-12-31-one-time-codes-design.md) (#202).
- What "needs attention" and "sorted without you" count exactly: #34, with
  the server query. Starting point: unread mails with the `important` tag,
  not flagged as phishing, still in the inbox; and mails filed
  automatically in the last 24 hours.
- Conversations (#39), attachments (#37) and the folder tree per account
  (#35) were not drawn. They follow the same rules; the folder tree goes
  in the Filters panel.
- The simulation badge and the confirmation for going active (#203; #23's
  comment on #77): the badge sits next to the app's name on a computer and
  at the top of every screen on a phone, open mail included; the switch is
  in Settings, Sorting, and the confirmation is a dialog.

## Calls made by the author

The owner chose the direction, the components approach and approved the
mockup. These were not discussed and can be changed: the preferences kept
per device, the behaviour between 600 and 900 px, statistics on their own
page, the sections of Settings, which two chips are there from the start
("Inbox", "Spam hidden"), the white background of HTML mail in dark
mode, and the 24 hours of "sorted without you".

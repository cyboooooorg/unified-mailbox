# Client foundations Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use
> superpowers:subagent-driven-development (recommended) or
> superpowers:executing-plans to implement this plan task-by-task. Steps use
> checkbox (`- [ ]`) syntax for tracking. The repository's `CLAUDE.md` wins on
> reviews: no review subagent after each task, one review of each branch before
> its pull request.

**Goal:** Everything the phase 3 screens share (#201), on a client whose CSP has
no known error (#78) and whose Svelte parts are tested in real browsers (#79).
No mail screen.

**Architecture:** `static/theme.js` alone reads, applies and stores the
appearance; the app talks to it through one typed module. Components in
`client/src/lib/ui/` use the token variables only, and wrap Bits UI for menu,
panel, dialog and tooltip. Tests run at three levels: Node for plain modules,
Vitest browser mode for components, and Playwright on the built files under the
real CSP.

**Tech Stack:** Svelte 5, SvelteKit 3, Bits UI 2.24.3 with its peer
`@internationalized/date` 3.12.4, `@lucide/svelte` 1.96.0,
`@fontsource-variable/schibsted-grotesk` 5.3.1, Vitest 5.1.2 with
`@vitest/browser-playwright` 5.1.2, `vitest-browser-svelte` 3.1.0, Playwright
1.66.1.

**Spec:** `docs/superpowers/specs/2026-12-24-ui-style-design.md`, sections
"Tokens" to "Components", "Layout", "Settings", "Accessibility", "CSP (#78)" and
"Order of work".

## Two pull requests

1. **`feat/client-test-setup`**, tasks 1 to 3: closes #79 and #78, and carries
   this plan. Small, no visible change. It pins today's behaviour (redirects,
   stream labels, pairing errors) before the screens are rebuilt.
2. **`feat/client-foundations`**, tasks 4 to 10: closes #201. Started again from
   `origin/main` once the first is merged.

Tokens, components and screens stay in one pull request: apart, the first would
show nothing to try on `develop`.

## Global Constraints

- The repository is public: invented data only, no real address, mail or token.
  Everything in it is in English; user-facing strings go through
  `messages/en.json` and `messages/fr.json`, both filled.
- A component uses the token variables only, never a literal colour. Sizes in
  `rem`.
- `style:` directives only, never a `style` attribute in a template.
- Never `'unsafe-inline'` in the CSP.
- Screens import from `lib/ui`, never from `bits-ui`.
- Lucide icons are imported one by one (`@lucide/svelte/icons/<name>`), 19 px.
- Icon buttons: 38 px on a computer, 44 px on a phone, always with an accessible
  name.
- Breakpoints on the available width: 600 px and 900 px.
- Smallest text: 13 px. Interface: 15 px. Corners: 6 px.
- Buttons, fields, navigation and menu items are at least as tall as icon
  buttons: 38 px, 44 px under 600 px.
- An error is `--ink` text next to Lucide's `circle-alert`, a connected stream
  is text only: the spec has no red or green token, so today's literal colours
  go.
- WCAG 2.2 AA: everything works with the keyboard, focus ring 2 px `--accent`;
  `prefers-reduced-motion` removes transitions.
- A control is shown only once it works; the navigation lists only the screens
  that exist.
- New dependencies are pinned to the versions above, in `devDependencies`.

## Review Focus

1. Stored appearance is corrupt, holds an unknown palette, or `localStorage`
   throws: the app starts with the defaults (task 4).
2. The device switches to dark while the app is open: the app follows only in
   "same as the device" (task 4).
3. The window crosses 600 px while a panel or menu is open: it stays open, with
   its content, in the other shape (task 7).
4. A second message arrives, or focus is on Undo, when the 8 seconds end: the
   new message gets its own 8 seconds, and Undo does not vanish under the focus
   (task 7).
5. French labels or 200 % text size on a 360 px wide phone: nothing is cut and
   the page does not scroll sideways (task 10).

## Facts established before this plan

A throwaway build (Svelte 5.63.0, Bits UI 2.24.3) was served with a CSP header
of `default-src 'self'` plus the hashed `style-src-attr`, in Playwright's
Chromium 161, Firefox 162 and WebKit 27.2 on Linux:

- dialog, menu, popover and tooltip opened with 0 violations in all three; after
  closing, `body` had its scroll and pointer events back, and the dialog
  returned the focus to its button. #1995 is fixed upstream since 2.19.3;
- the tooltip was placed right above its button in all three: the wrong position
  of the trial was not reproduced. Task 6 pins it;
- the hash removed the violation of the matching attribute in all three. A
  `style` attribute without a hash was reported in all three, but Chromium and
  WebKit still applied it when Svelte cloned it from a template: the tests count
  violations, a computed style proves nothing there.

Tried on a copy of the client: a panel and a menu that swap `Content` for
`ContentStatic` at 600 px stay open and give the focus back in the three
browsers; a route with only a redirecting `+page.ts` builds; Vitest serves
`/theme.js` from `static/`.

Not covered by any of this, and to be said in the pull request: Safari itself on
macOS and iOS (WebKit on Linux is a close relative, not the same browser), the
iOS and Android web views, and engines as old as iOS 16.

**#79, environment: Vitest browser mode (recommended).** It is stable since
Vitest 4 ([announcement](https://vitest.dev/blog/vitest-4)), and Vitest warns
that jsdom only simulates a browser, so results may differ
([why](https://vitest.dev/guide/browser/why)). jsdom does no layout and does not
enforce a CSP: it cannot see a misplaced tooltip or a blocked style. A trial on
this client ran both redirects, three of the four stream labels and one CSP
check in the three browsers, in 5 seconds, `$app/navigation` and `$app/state`
replaced with `vi.mock`. The cost is a browser download, on each machine and in
CI.

## File Structure

```text
client/
  static/theme.js                 appearance: read, apply, store, follow the device
  e2e/
    serve.ts                      serves a build with the SPA fallback, a fake API, a CSP
    browsers.ts                   runs a test in the three browsers, collects violations
    csp.test.ts                   the built app under its CSP
    appearance.test.ts            first paint, navigation, widths (PR 2)
    ui-csp.test.ts                the gallery under the app's CSP (PR 2)
    gallery/                      page with every lib/ui component, never shipped (PR 2)
  src/lib/
    ui/tokens.css, ui/base.css    tokens; font, focus ring, element defaults
    ui/*.svelte, ui/index.ts      the components, their only public entry
    ui/messages.svelte.ts         the message queue
    theme/theme.svelte.ts         typed access to theme.js
    nav/Nav.svelte                the navigation
    settings/*Section.svelte      Appearance, Language, Devices, System status
  src/routes/settings/+page.svelte   the sections, and the event stream
  src/routes/+page.ts             redirects / to /settings
```

---

## Pull request 1: tests and CSP

### Task 1: Component tests in real browsers (#79)

**Files:**

- Modify: `client/package.json`, `client/vite.config.ts` (`test.projects`),
  `.github/workflows/server.yml`, `client/README.md`, `README.md` (Checks),
  `CLAUDE.md` (Checks)
- Create: `client/src/routes/layout.svelte.test.ts`,
  `client/src/routes/page.svelte.test.ts`,
  `client/src/routes/pair/page.svelte.test.ts`

**Interfaces:**

- Produces: Vitest projects `unit` (Node, today's `server` project renamed) and
  `browser` (`src/**/*.svelte.test.ts`, headless, instances `chromium`,
  `firefox`, `webkit`); `npm test` runs these two by name, so that the `e2e`
  project of task 3, which needs a build, stays out; `npm run browsers:install`
  is `playwright install chromium-headless-shell firefox webkit`.

- [ ] **Step 1:** Add the dev dependencies and the `browser` project
      (`provider: playwright()`, `screenshotFailures: false`).
- [ ] **Step 2:** `layout.svelte.test.ts`, with `$app/navigation`, `$app/state`
      and the session mocked through `vi.hoisted` and `vi.mock`:

| Test                                            | Session, path       | Assertion                                                   |
| ----------------------------------------------- | ------------------- | ----------------------------------------------------------- |
| `sends an unpaired browser to /pair`            | signed out, `/`     | `goto('/pair', { replaceState: true })`, children not shown |
| `sends a paired browser away from /pair`        | signed in, `/pair`  | `goto('/', { replaceState: true })`, children not shown     |
| `shows the page to a paired browser`            | signed in, `/`      | no `goto`, children shown                                   |
| `shows the pairing page to an unpaired browser` | signed out, `/pair` | no `goto`, children shown                                   |

- [ ] **Step 3:** `page.svelte.test.ts`: `connectEvents` mocked to capture its
      options. For each of the four `StreamState` values, `onState(state)` shows
      exactly `Connecting…`, `Connected`, `Reconnecting…`, `Disconnected` (full
      text: `getByText` matches exactly).
- [ ] **Step 4:** `pair/page.svelte.test.ts`, `api.POST` mocked, assertions on
      `getByRole('alert')`: a refused code shows `describeError` of the body; a
      rejected request shows `genericError()`; a blank name (spaces) shows the
      validation message and sends nothing; success calls `session.signIn` with
      the token and `goto('/')`; the button is disabled while the request runs.
- [ ] **Step 5:** Prove the tests can fail: swap two stream labels, invert one
      redirect, remove the alert; each breaks its test. Restore.
- [ ] **Step 6:** CI: cache `~/.cache/ms-playwright` by the hash of
      `package-lock.json`, then
      `npx playwright install --with-deps chromium-headless-shell firefox webkit`.
      Document `npm run browsers:install` as a prerequisite of `mise run ci`,
      next to `npm ci`.
- [ ] **Step 7:** `npm test`, `npm run check`, `npm run lint` pass. Commit
      `test(client): run component tests in real browsers`.

### Task 2: Allow the announcer's style by its hash (#78)

**Files:**

- Modify: `client/vite.config.ts` (CSP), `client/scripts/check-csp.mjs`,
  `client/src/routes/+layout.svelte` (remove the `<style>` block),
  `client/eslint.config.js`, `client/tsconfig.json` (`include` gains `scripts`
  and `e2e`, or the typed lint refuses their tests), `client/README.md` (its CSP
  paragraph and `check:csp`), `README.md` (its CSP check)
- Create: `client/scripts/csp.mjs`, `client/scripts/csp.test.ts`

**Interfaces:**

- Produces, in `scripts/csp.mjs`: `readPolicy(html: string): string` (the
  content of the CSP `<meta>`, `''` when absent) and
  `policyErrors(policy: string, assets: string[]): string[]` (empty when
  correct). `check-csp.mjs` reads the build, prints the errors and exits 1 if
  there is any.

- [ ] **Step 1:** Write `csp.test.ts` (project `unit`, whose `include` gains
      `scripts/**/*.test.ts`), on invented policies and assets. `policyErrors`
      reports: no hash in `script-src`; `'unsafe-inline'` in `script-src`,
      `style-src`, `style-src-elem`, `style-src-attr` or `default-src`;
      `style-src-attr` missing; `'unsafe-hashes'` missing from it; the
      announcer's attribute hashing to another value; the announcer not found in
      the assets. A correct policy reports nothing.
- [ ] **Step 2:** Run it: it fails, the module does not exist. Implement with
      `node:crypto`; the attribute is
      `id="svelte-announcer"[^>]*style="([^"]*)"` in the built JavaScript.
- [ ] **Step 3:** Add to `kit.csp.directives`:
      `'style-src-attr': ['unsafe-hashes', 'sha256-S8qMpvofolR8Mpjy4kQvEm7m1q8clzU4dfDH0AmvZjo=']`,
      the hash for SvelteKit 3.4.1. The error for a stale hash prints the
      expected value.
- [ ] **Step 4:** Remove the copied rules from `+layout.svelte`.
- [ ] **Step 5:** ESLint for `**/*.svelte`: `no-restricted-syntax` with the
      selector `SvelteAttribute[key.name="style"]`. Checked in a trial: it
      refuses `style="…"` and `style={…}`, and accepts `style:color={…}`.
- [ ] **Step 6:** `npm run build && npm run check:csp` passes; with one
      character of the hash changed it fails. Commit
      `fix(client): allow the route announcer's style by its hash`.

### Task 3: Check the built app under its CSP

**Files:**

- Create: `client/e2e/serve.ts`, `client/e2e/browsers.ts`,
  `client/e2e/csp.test.ts`
- Modify: `client/vite.config.ts` (project `e2e`, Node), `client/package.json`
  (`test:e2e`), `mise.toml` (after `check:csp`), `client/README.md`

**Interfaces:**

- Produces:
  `serve(dir: string, options?: { csp?: string }): Promise<{ url: string; close(): Promise<void> }>`,
  answering `/api/v1/*` with invented JSON and an open event stream;
  `eachBrowser(name: string, run: (page: Page, violations: () => Promise<string[]>) => Promise<void>): void`,
  which declares one concurrent test per browser and records
  `securitypolicyviolation` from before the first script.

- [ ] **Step 1:** `csp.test.ts`, in each browser: load `/` unpaired and arrive
      on `/pair`; pair with an invented code and arrive on the status page. Then
      `#svelte-announcer` exists, is 1 px wide, and `violations()` is `[]`.
- [ ] **Step 2:** Control: the same server with `style-src-attr 'none'` added as
      a header reports at least one violation, so an empty list means something.
- [ ] **Step 3:** `npm run test:e2e` passes, and fails on a build made without
      the hash. Commit `test(client): check the built app under its CSP`.

**End of pull request 1:** `mise run ci`, the three end-of-branch agents,
`Closes #79`, `Closes #78`, `Refs #201`. This plan ships with it.

---

## Pull request 2: foundations

### Task 4: Tokens and `theme.js`

**Files:**

- Create: `client/static/theme.js`, `client/src/lib/theme/theme.svelte.ts`,
  `client/src/lib/ui/tokens.css`, `client/src/lib/theme/theme.svelte.test.ts`,
  `client/src/lib/ui/tokens.test.ts`, `client/e2e/appearance.test.ts`
- Modify: `client/src/app.html`, `client/src/app.d.ts`,
  `client/src/routes/+layout.svelte` (import `tokens.css`),
  `client/eslint.config.js` (no typed lint for `static/`),
  `client/.prettierignore` (`/static/` becomes `/static/robots.txt`, so
  `theme.js` is checked)

**Interfaces:**

- `theme.js`, a classic script, sets
  `window.unifiedMailboxTheme: { get(): Appearance; set(change: Partial<Appearance>): void; resolved(): 'light' | 'dark'; subscribe(run: () => void): () => void }`,
  typed in `app.d.ts`.
- `theme.svelte.ts` exports `type Mode = 'device' | 'light' | 'dark'`,
  `type Palette = 'highlighter' | 'ledger' | 'indigo'`,
  `type Density = 'airy' | 'compact'`,
  `interface Appearance { mode: Mode; palette: Palette; density: Density }`, and
  `theme` with reactive `appearance`, `resolvedMode`, and `set(change)`.
- `tokens.css` also defines what the spec leaves without a value: `--shadow` and
  `--scrim` (what floats, behind a dialog or a sheet), and `--row-y`, the
  padding of a list row, `0.75rem` airy and `0.4375rem` compact. The lists of
  Settings use `--row-y`, so density has a visible effect at once.
- Storage: `localStorage`, key `unified-mailbox.appearance`, JSON of
  `Appearance`.

- [ ] **Step 1:** `tokens.test.ts` (Node) reads `tokens.css` and `theme.js`: the
      nine colour variables of the six palette and mode pairs equal the spec's
      table, copied into the test; the `--bg` table inside `theme.js` equals the
      stylesheet; every pair of text and background reaches 4.5:1 (`--ink` and
      `--mute` on `--bg` and `--sel`, `--on-accent` on `--accent`, `--on-hl` on
      `--hl`).
- [ ] **Step 2:** `theme.svelte.test.ts` (browsers) loads `/theme.js` in the
      page: defaults are `device`, `highlighter`, `airy`; a choice is stored and
      read back; invalid JSON and an unknown palette give the default of that
      field only; a throwing `localStorage` still applies the choice;
      `set({ palette })` changes neither mode nor density; `color-scheme` and
      the single `theme-color` meta tag follow the resolved mode and the
      palette.
- [ ] **Step 3:** Implement. `theme.js` sets `data-palette`, `data-mode`
      (resolved), `data-density`, and through the CSSOM `color-scheme` and the
      root's `background-color`, so that no white flash precedes the stylesheet;
      it creates or updates `<meta name="theme-color">` and listens to
      `prefers-color-scheme`. `theme.svelte.ts` holds no rule of its own.
- [ ] **Step 4:** `app.html`: `<script src="/theme.js"></script>` before
      `%sveltekit.head%`, and `viewport-fit=cover`.
- [ ] **Step 5:** `appearance.test.ts` (built app, three browsers): with dark
      and Ledger stored and the app's JavaScript blocked, the root already has
      `data-mode="dark"` and the background `#101614`; with `device`,
      `page.emulateMedia` switches the mode without a reload; with `light`, it
      does not; no violation.
- [ ] **Step 6:** Commit
      `feat(client): add the colour tokens and the appearance script`.

### Task 5: Font, base styles, and the components of our own

**Files:**

- Create in `client/src/lib/ui/`: `base.css`, `Button.svelte`,
  `TextField.svelte`, `Select.svelte`, `RadioGroup.svelte`, `Checkbox.svelte`,
  `Tag.svelte`, `index.ts`, `controls.svelte.test.ts`
- Modify: `client/src/routes/+layout.svelte`

**Interfaces:**

- `Button { variant?: 'primary' | 'quiet'; type?: 'button' | 'submit'; disabled?: boolean; onclick?; children }`
- `TextField { label: string; value: string (bindable); ...native input attributes }`
- `Select<T extends string> { label: string; value: T; options: { value: T; label: string }[]; onchange(value: T): void }`
- `RadioGroup<T extends string>`: the props of `Select`; native radios in a
  `fieldset`, shown as segments.
- `Checkbox { label: string; checked: boolean (bindable); disabled?: boolean }`
- `Tag { name: string; color: string }`: a dot filled with
  `style:--tag={color}`, the name in `--mute`.

- [ ] **Step 1:** Tests by role and accessible name: each control works with the
      keyboard alone (arrows in `RadioGroup`, Space on `Checkbox`); a submit
      button submits; a disabled button does not call `onclick`; each is at
      least 38 px tall at 1000 px and 44 px at 390 px; the focus ring is 2 px of
      `--accent`; the border of `Checkbox` and `TextField` is `--mute`; `Tag`
      puts the colour on the dot and never on the text.
- [ ] **Step 2:** Implement. `base.css` imports the font (normal style only)
      with `system-ui, sans-serif` behind it, sets 15 px as `0.9375rem`, the
      focus ring and the reduced motion rule. `TextField` and `Select` use 16 px
      under 600 px: Safari on iOS zooms the page when a smaller field takes the
      focus.
- [ ] **Step 3:** Commit `feat(client): add the font and the basic controls`.

### Task 6: Icon button, tooltip and dialog

**Files:**

- Create in `client/src/lib/ui/`: `Tooltip.svelte`, `IconButton.svelte`,
  `Dialog.svelte`, `overlays.svelte.test.ts`
- Modify: `client/src/lib/ui/index.ts`

**Interfaces:**

- `Tooltip { text: string; trigger: Snippet<[Record<string, unknown>]> }`, with
  its own Bits UI provider.
- `IconButton { label: string; icon: Component; pressed?: boolean; disabled?: boolean; onclick?(): void }`:
  `label` is both the accessible name and the tooltip; `aria-pressed` only when
  `pressed` is given.
- `Dialog { open: boolean (bindable); title: string; description?: string; children?: Snippet; actions: Snippet }`

- [ ] **Step 1:** Tooltip tests: hover and keyboard focus both show it; its box
      is within 12 px of the button, overlaps it horizontally, and is not at the
      top left corner; Escape hides it. Measured again with the button at the
      right edge: it stays inside the window.
- [ ] **Step 2:** `IconButton` tests: 38 px at a 1000 px width, 44 px at 390 px;
      name and `aria-pressed` as given.
- [ ] **Step 3:** Dialog tests: focus enters and stays inside; Escape closes and
      returns the focus to the opener; after closing, `body` has
      `pointer-events: auto` and can scroll; opened and closed twice in a row,
      the same.
- [ ] **Step 4:** Implement, then commit
      `feat(client): add the icon button, tooltip and dialog`.

### Task 7: Panel, menu and message with undo

**Files:**

- Create in `client/src/lib/ui/`: `Panel.svelte`, `Menu.svelte`,
  `Messages.svelte`, `messages.svelte.ts`, `panel.svelte.test.ts`,
  `messages.svelte.test.ts`
- Modify: `client/src/lib/ui/index.ts`, `client/src/routes/+layout.svelte`
  (mounts `<Messages />`), `client/messages/{en,fr}.json` (Undo)

**Interfaces:**

- `Panel { label: string; icon?: Component; open?: boolean (bindable); children: Snippet }`
- `Menu { label: string; icon?: Component; items: MenuItem[] }`,
  `interface MenuItem { label: string; disabled?: boolean; onselect(): void }`.
  Same shapes as `Panel`, with menu roles and keys.
- `messages: { show(text: string, options?: { undo?(): void }): void }`,
  `MESSAGE_MS = 8000`; `<Messages />` is mounted once, in the layout.

Both use Bits UI's `Content` from 600 px and `ContentStatic`, placed at the
bottom by our CSS, below: the floating wrapper of `Content` has a transform,
inside which a sheet could not be fixed to the window.

- [ ] **Step 1:** Panel and menu tests: at 1000 px the content is within 8 px of
      its button; at 390 px it is as wide as the window and at its bottom;
      crossing 600 px while open keeps it open (the content is mounted again, so
      its state belongs to the caller); arrows move in the menu, Enter selects,
      a disabled item stays listed and does nothing, Escape closes and returns
      the focus.
- [ ] **Step 2:** Message tests, faking `setTimeout` and `clearTimeout` only:
      shown in a `role="status"` region that exists before the message; gone at
      8 s, still there at 7.9 s; Undo runs once and hides it; a second message
      replaces the first and has its own 8 s; the countdown stops while the
      pointer or the focus is on it, and starts again from 8 s after.
- [ ] **Step 3:** Implement, then commit
      `feat(client): add the panel, the menu and the messages`.

### Task 8: Every component under the real CSP

**Files:**

- Create: `client/e2e/gallery/` (`index.html`, `main.ts`, `Gallery.svelte`,
  `vite.config.ts`), `client/e2e/ui-csp.test.ts`
- Modify: `client/package.json` (`test:e2e` builds the gallery first, into
  `client/e2e/gallery/dist`), `client/.gitignore` (that folder)

- [ ] **Step 1:** `ui-csp.test.ts` serves the gallery with the policy read by
      `readPolicy` from `build/index.html`, as a header. In each browser it
      opens and closes the dialog, the menu, the panel and a tooltip, at 1000 px
      and 390 px, and shows a message. `violations()` stays `[]`.
- [ ] **Step 2:** Control: a `style` attribute set by the test itself is
      reported.
- [ ] **Step 3:** Commit `test(client): check the components under the CSP`.

### Task 9: Settings, and the two screens moved

**Files:**

- Create: `client/src/routes/settings/+page.svelte`,
  `client/src/routes/+page.ts`,
  `client/src/lib/settings/{Appearance,Language,Devices,SystemStatus}Section.svelte`,
  `client/src/lib/settings/appearance.svelte.test.ts`
- Delete: `client/src/routes/+page.svelte`,
  `client/src/lib/i18n/LanguagePicker.svelte` (becomes `LanguageSection`)
- Move: `client/src/routes/page.svelte.test.ts` to `client/src/routes/settings/`
- Modify: `client/src/routes/pair/+page.svelte`,
  `client/src/lib/auth/device-name.ts` and its test,
  `client/messages/{en,fr}.json`, `client/e2e/csp.test.ts` (pairing now ends on
  `/settings`), `client/README.md`, `README.md` (Web client)

**Interfaces:**

- `+page.ts` redirects `/` to `/settings`. The settings page keeps the event
  stream and the loads of today's status page and passes them down:
  `DevicesSection { devices: Loaded<DeviceDto[]> }`,
  `SystemStatusSection { health: HealthDto | null; healthFailed: boolean; jobs: Loaded<JobDto[]>; stream: StreamState }`.

- [ ] **Step 1:** Move the stream label tests, and add: the current device is
      marked; one part failing leaves the others shown; a refused language
      change shows the error and restores the choice.
- [ ] **Step 2:** `appearance.svelte.test.ts`: choosing a mode, a palette and a
      density changes the matching `data-*` attribute at once; the stored choice
      is selected when the page opens.
- [ ] **Step 3:** Implement. The pairing tests of task 1 must pass unchanged on
      the rebuilt form, and the redirect tests on the layout. The device name
      errors, in English only today, become messages; add the French text and
      test it.
- [ ] **Step 4:** Documentation: `client/README.md` (layout, `lib/ui`,
      appearance, tests, gallery) and "Web client" in `README.md`.
- [ ] **Step 5:** Commit
      `feat(client): add the settings page and restyle pairing`.

### Task 10: Navigation

**Files:**

- Create: `client/src/lib/nav/Nav.svelte`,
  `client/src/lib/nav/nav.svelte.test.ts`
- Modify: `client/src/routes/+layout.svelte`, `client/messages/{en,fr}.json`,
  `client/e2e/appearance.test.ts`

**Interfaces:**

- `Nav { items: { href: string; label: string; icon: Component }[]; current: string }`.
  The only item is `/settings` for now; icons show in the bottom bar only, above
  the label. One `<nav>`, placed by CSS: on top from 600 px, with the app's name
  and the light or dark icon button; at the bottom below, with
  `env(safe-area-inset-*)`.

- [ ] **Step 1:** Tests: `aria-current="page"` on the current item only; the
      mode button is absent below 600 px; it switches the resolved mode, from
      "same as the device" too, and its name says what it will do; no navigation
      on `/pair`.
- [ ] **Step 2:** In `appearance.test.ts`: at 360 px, in French, with a root
      font size of 200 %, the page is no wider than the window, and the end of
      the page can be scrolled clear of the bottom navigation.
- [ ] **Step 3:** Implement, describe the navigation in `client/README.md`, then
      commit `feat(client): add the navigation`.

### Before pull request 2

- [ ] `mise run ci`.
- [ ] Screenshots for the owner, before the pull request opens: pairing,
      settings and the gallery, at 1280 px and 390 px, in light and dark, with
      invented data.
- [ ] `branch-reviewer`, `test-reviewer`, then `issue-auditor`. `Closes #201`.
- [ ] Comment on #58: what was checked in which engine, and that the iOS and
      Android web views are still to be tried there.

## Left out, on purpose

- Mail row, filter chip and search field: the spec's order of work gives the
  first two to #35 and the last to #38.
- Revoking a device or showing a pairing code from Settings: the routes exist,
  but today's screen does not do it and the spec asks only to move that screen.
  Filed as #205.
- The event types missing from the client: #104.

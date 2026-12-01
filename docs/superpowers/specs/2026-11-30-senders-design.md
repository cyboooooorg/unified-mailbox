# Trusted and known senders

Issue: #24. Related: #10 (`decide`), #12 (configuration), #25 (tags,
`ARCHIVE_CATEGORIES`), #63 (`Category::Unknown`), #22 (process a mail,
first caller of `decide`), #43 (manual corrections), #26 (audit), #36
(mail reader, remote images), #54 (settings export and import).

## Intent

`decide` (domain, #10) already takes two booleans, `trusted` and
`known_sender`, but nothing computes them. This step adds what computes
them:

- the trusted-sender patterns, from the configuration and from the
  database, and the API to manage the stored ones;
- the "known sender" query over the stored mails.

#22 wires both into `decide` when it processes a mail. No mail is
stored yet (no provider, no sync), so the known-sender query is tested
on rows the tests insert. There is no client screen yet (#77 first).

## Mailbot's behavior (reference)

From `app/config.py:7-8,42,83-90`, `app/worker.py:85-107,698-760,902-913`,
`app/db.py:88-91,421,2257-2290`, `app/main.py:2197-2233` and
`tests/test_known_senders.py`:

- **Patterns.** A pattern with `@` is an exact address. Without `@` it
  is a domain and also covers its subdomains (`domain == p` or
  `domain.endswith("." + p)`, so `evil-example.com` does not match
  `example.com`). No wildcard, no plus-addressing (`a+x@` is not `a@`).
  Matching lowercases the address, not the stored pattern.
- **Sources.** `TRUSTED_SENDERS` (comma list, lowercased, read once)
  and the `trusted_senders` table, merged at match time. Env patterns
  are read-only in the UI. Adding goes through the "Always accept"
  button on a mail, the settings import, or the env; there is no
  free-form add. `DELETE /api/trusted/{pattern}` always answers ok,
  even for an unknown or env pattern.
- **"Always accept".** The pattern is the full address when the
  sender's domain is one of 22 public webmail domains, the domain
  otherwise (`trust_pattern`). The route stores it, rescues the mail
  from junk, then rescues every other unreviewed junk mail that passed
  DMARC and matches.
- **Known senders.** Computed on the fly, exact address, across all
  accounts (`known_sender`). Any one of:
  1. the user wrote to them: the address is one of the parsed
     recipients of a sent mail (not a substring);
  2. one of their mails was rescued (`review = 'rescued'`) or corrected
     away from spam (`corrected_from = 'spam'`), whatever its DMARC;
  3. at least 2 other mails from them (`KNOWN_MIN_MAILS`) passed DMARC,
     have a category other than spam and the refused one, are not
     phishing, and are not in junk. The mail being judged is excluded.

  Nothing expires. No API lists known senders.
- **Effect** (`decide`, already ported): in junk, trusted with DMARC is
  rescued; elsewhere, trusted with DMARC is never moved (no junk, no
  archive); a spam or phishing verdict at or above the threshold goes
  to junk unless `PROTECT_KNOWN_SENDERS` and the sender is known and
  the mail passed DMARC. A known sender is not exempt from archiving.
- **Tests.** Only `tests/test_known_senders.py` (sent recipients with a
  display name and the substring trap, rescued, corrected, the
  threshold of 2, spam and unauthenticated mails not counting, phishing
  not counting until cleared, protection off). Nothing tests patterns,
  matching, the env list or the trust route.

## Approaches

- **A. Trusted senders end to end, plus the known-sender query**
  (chosen). Domain, configuration, repository, use cases and API for
  trusted senders; the known-sender rule as a SQLite query behind a
  port, tested on inserted rows; an application service that answers
  both questions for a sender, ready for #22.
- **B. Trusted senders only; known senders move to #22.** Smaller, but
  #22 grows and Mailbot's known-sender rule and edge cases get buried
  in the "process a mail" use case.

## Decisions

### Kept from Mailbot

- Pattern kinds and matching as above: exact address, or domain
  covering its subdomains with a `.` boundary.
- `TRUSTED_SENDERS` is a comma list, read once at startup, merged with
  the stored patterns when matching, never copied into the database,
  and read-only through the API.
- The trusted bypass requires DMARC (already in `decide`, decided on
  #24).
- Known senders: exact address, all accounts, computed on the fly,
  conditions 1 and 3 above, condition 2 for rescued mails, threshold 2,
  the judged mail excluded, no expiry, no listing API.
- The known-sender protection only cancels a junk move and needs the
  judged mail's own DMARC pass; a known sender's mail is still archived
  (already in `decide`).
- `PUBLIC_DOMAINS`: Mailbot's 22 webmail domains.

### Changed from Mailbot

- **A public webmail domain is never a trusted pattern.** A domain
  pattern equal to one of `PUBLIC_DOMAINS` (`gmail.com`, `outlook.fr`…)
  is refused, in the API (422 `invalid_request`, message
  `public_domain`) and in `TRUSTED_SENDERS`
  (startup fails). Trusting it would trust every account on it, and
  DMARC passes for all of them. An address on such a domain
  (`friend@gmail.com`) is accepted. Mailbot applied the list only to
  the "Always accept" button.
- **Patterns are validated and normalized**, on every input (API,
  configuration, path parameter):
  - trimmed and lowercased;
  - a leading `@` is dropped, so `@example.com` is the domain
    `example.com` (the way Mailbot's UI displays a domain);
  - an address must parse as `EmailAddress`;
  - a domain must have at least two non-empty labels separated by dots
    (refuses `com`, `fr`, `.example.com`, `example..com`) and only
    letters, digits, `-` and `.`; no `*`, no whitespace, no second `@`.
  Mailbot validated nothing outside the import.
- **Recipients are parsed addresses.** Mailbot matched the display-name
  form of `To`; here `recipients` is stored as a JSON array of parsed
  addresses, so there is no equivalent parsing. The substring trap
  (`bob@example.com` is not `rob@example.com`) is still tested.
- **Free-form add.** `POST /api/v1/trusted-senders` adds a pattern
  directly. Mailbot had only the per-mail button and the import.
- **Errors instead of silent success.** Adding a pattern already stored
  or in the configuration answers 409 `trusted_sender_exists`. Deleting
  an unknown pattern answers 404; deleting a configuration pattern
  answers 409 `trusted_sender_from_config`.
- **`ARCHIVE_CATEGORIES` must name live tags.** Left open by #12 and
  #25. At startup, after `SeedTags`, each key must be an existing tag,
  or startup fails with a message naming the key. A user tag is
  created first through the API, then added to `ARCHIVE_CATEGORIES`
  before a restart; the README says so. `DeleteTag` already refuses to
  delete a tag in the set (#25), so the set stays valid while running.

### Left to later issues

- **"Always accept" from a mail**, with the rescue of that mail and of
  the other matching junk mails: it needs the mail store and
  `MailProvider` (#16, #22). The pattern derivation
  (`TrustedPattern::for_sender`) lands in `domain` now, tested, for
  that issue to use. An issue is filed for the route.
- **Corrections away from spam make the sender known** (Mailbot's
  `corrected_from = 'spam'`). The schema has no record of a correction
  yet; #43 adds it and extends the known-sender query. A comment on #43
  records it.
- **Remote images load only for trusted senders with DMARC**: #36. A
  comment on #36 records it.
- **Export and import of trusted patterns**: #54. A comment on #54
  records it.
- **Audit of pattern add and remove** (Mailbot: resource `trusted`, no
  row when nothing changed): #26. A comment on #26 records it.

### Dropped

- Nothing beyond the silent-success behaviors replaced above.

## Design

### Domain (`domain/src/sender.rs`)

- `TrustedPattern` is an enum `Address(EmailAddress) | Domain(String)`
  (the domain held normalized), with `TrustedPattern::parse(&str) ->
  Result<Self, TrustedPatternError>`, `as_str()` (`"a@x.fr"` or
  `"x.fr"`, the stored form) and `matches(&EmailAddress) -> bool`.
- `TrustedPatternError`: `Empty`, `InvalidAddress`, `InvalidDomain`,
  `PublicDomain`, each with a stable code string, like `TagError`.
- `PUBLIC_DOMAINS: [&str; 22]`.
- `TrustedPattern::for_sender(&EmailAddress) -> TrustedPattern`: the
  address on a public domain, the domain otherwise.
- `TrustedSet` holds the configuration patterns and the stored ones,
  with `matches(&EmailAddress) -> bool` and `source(&TrustedPattern)`.
- `KNOWN_MIN_MAILS: u32 = 2`.
- `Event::TrustedSendersChanged`.

### Ports (`ports/src/senders.rs`)

- `TrustedSenderRepository`: `list() -> Vec<StoredPattern>` (pattern,
  `created_at`), `insert(&TrustedPattern, DateTime<Utc>) -> Result<(),
  TrustedSenderWriteError>` (`Exists` on a primary-key clash),
  `delete(&str) -> Result<bool, RepositoryError>` (the stored text, so
  a row that no longer parses can be removed). `list` skips and logs
  (`tracing::warn!`) a stored row that no longer parses, for instance a
  domain added to `PUBLIC_DOMAINS` since, instead of failing the list.
- `KnownSenders`: `is_known(&EmailAddress, exclude: Option<(AccountId,
  &ProviderMailId)>) -> Result<bool, RepositoryError>`. `exclude` is
  the judged mail when it is already stored; #22 decides whether it
  stores before or after deciding.

### SQLite

- `trusted_senders` as in `0001_initial.sql`, no migration.
- `is_known` is one query over `mails`, matching `sender` without case
  (index `mails_sender`):
  - a `location = 'sent'` row whose `recipients` JSON array holds the
    address (`json_each`, exact match after lowercasing);
  - or a row with `review = 'rescued'`;
  - or at least `KNOWN_MIN_MAILS` rows with `dmarc_passed = 1`,
    `category` not NULL and not `spam` or `unknown`, `is_phishing = 0`,
    `location <> 'junk'`;
  - the rescued and legitimate-mail clauses exclude the `exclude` row;
    the sent clause does not (Mailbot has no such exclusion, and the
    judged mail is never a sent mail).

  The legit-mail filter is Mailbot's SQL as is (`app/db.py:2268-2272`):
  NULL categories (unclassified, or left by a tag deletion) do not
  count, and mails in the trash or the archive do count, since moving a
  mail there says nothing about its sender (author's call, a straight
  port).

  The recipients JSON holds lowercased addresses (they are
  `EmailAddress`), so a builder checks that on insert.

### Use cases (`application/src/senders/`)

- `ListTrustedSenders` returns configuration patterns first (source
  `config`, no `created_at`), then stored ones in creation order
  (source `user`). A stored pattern also in the configuration is shown
  once, as `config`.
- `AddTrustedSender(pattern: &str)`: parse, refuse when in the
  configuration or stored (`Exists`), insert, publish
  `TrustedSendersChanged`.
- `RemoveTrustedSender(pattern: &str)`: parse, refuse when in the
  configuration (`FromConfig`), delete, `NotFound` when nothing was
  deleted, publish on success. When the text does not parse, it is
  normalized the same way (trimmed, lowercased, one leading `@`
  dropped) and deleted as is: a stored row that no longer parses can
  still be removed (success, event published); when no row matches, the
  answer is the `Invalid` error.
- `SenderStanding::execute(sender, exclude) -> Standing { trusted,
  known }`: `trusted` from the merged set, `known` from `KnownSenders`.
  It reports facts; DMARC and `protect_known_senders` stay in `decide`.
  It takes an `&EmailAddress`: a mail with no parsable sender
  (`MailMeta.sender` is `None`) is neither trusted nor known, and the
  caller passes `false` for both without calling it.
  `known` is only queried when `trusted` is false or the caller needs
  it (builder's call).
- `SenderUseCaseError`: `Invalid(TrustedPatternError)`, `Exists`,
  `FromConfig`, `NotFound`, `Repository`.
- `Deps` gains `trusted_senders`, `known_senders` and
  `trusted_config: Vec<TrustedPattern>` (a value, like `archive_tags`).
  The use cases build a `TrustedSet` from it and the stored patterns on
  each call, so a pattern added through the API applies at once.

### HTTP (`http/src/senders.rs`)

```text
GET    /api/v1/trusted-senders
       200 [{pattern, kind: "address"|"domain", source: "config"|"user", created_at: string|null}]
POST   /api/v1/trusted-senders  {pattern}
       201 {same item} | 409 trusted_sender_exists | 422 invalid_request
DELETE /api/v1/trusted-senders/{pattern}
       204 | 404 not_found | 409 trusted_sender_from_config | 422 invalid_request
SSE    {"type": "trusted_senders_changed"}
```

- The pattern in the path is percent-decoded and parsed like the body,
  so `@Example.COM` deletes `example.com`.
- Invalid patterns answer 422 `invalid_request` with the
  `TrustedPatternError` code as the message, as tags do.
- Every route requires the device token. The contract and the client's
  generated code are regenerated in the same commit.

### App

- `config.rs` reads `TRUSTED_SENDERS` (comma list, each parsed with
  `TrustedPattern::parse`; a bad or public-domain entry fails startup
  with the variable name and the entry), adds it to `KNOWN_VARIABLES`.
- After `SeedTags`, `serve()` checks `ARCHIVE_CATEGORIES` against the
  live tags and fails on a missing key.
- `main.rs` stops logging `protect_known_senders` only if a use case
  consumes the policy here; otherwise it stays until #22.

### Documentation

README: Configuration table (`TRUSTED_SENDERS`, the `ARCHIVE_CATEGORIES`
live-tag rule), the API section; `.env.example`; the SQLite adapter
README (trusted senders implemented).

## Tests

- **Domain.** Address and domain parsing, the leading `@`, case and
  trimming; refused inputs (empty, `com`, `*.x.fr`, `a@b@c`, spaces,
  `.x.fr`, `x..fr`, `gmail.com`, `GMAIL.COM`, `@gmail.com`);
  `friend@gmail.com` accepted; matching: exact address, domain,
  subdomain, `evil-example.com` not matching `example.com`,
  `a+x@x.fr` not matching `a@x.fr`; `for_sender` on a public and a
  private domain.
- **SQLite.** Each known-sender condition alone; the sent-recipients
  trap (`apapa@` vs `papa@`) and case; rescued; one legit mail not
  enough, two enough; spam, `unknown`, NULL category, phishing, junk
  location and failed DMARC not counting; the excluded row not
  counting; another account's mails counting. Repository: insert, the
  duplicate, delete of a missing pattern, creation order.
- **Use cases.** Add and remove, each refusal, configuration patterns
  listed first and not deletable, a stored duplicate of a configuration
  pattern listed once, events on success only; `SenderStanding` with a
  configuration pattern, a stored pattern and a known sender.
- **Config and startup.** `TRUSTED_SENDERS` parsed, a bad entry and a
  public domain failing startup; `ARCHIVE_CATEGORIES` naming a missing
  tag failing startup, a default tag passing.
- **HTTP.** Status and error codes for each case, the path pattern
  normalized, the DTO shape, auth on every route, the SSE event.

## Non-goals

- A client screen (#77 first).
- Calling `decide` (#22).
- The "Always accept" route and rescues, corrections, remote images,
  export and import, audit: see "Left to later issues".

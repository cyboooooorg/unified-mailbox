# Tags: defaults, CRUD and API

Issue: #25. Related: #62 (i18n, default tag names), #63
(`Category::Unknown`, re-filing the mails of a deleted tag), #19
(classifier port and Claude API adapter), #26 (audit), #16 and #22
(provider labels), #11 (sqlite adapter).

## Intent

The classifier sorts mail into the user's tags, and each tag's
description is the instruction the prompt gives the model. The user
must be able to create, rename, describe, recolour and delete tags, and
start with a sensible default set. This step adds the domain rules, the
storage, the use cases and the API. There is no client screen yet: that
waits for the UI style discussion (#77).

## Mailbot's behavior (reference)

From `app/tags.py`, `app/main.py:1295-1360`, `app/db.py` and the tests:

- Eight default tags are seeded once, when the `tags` table is empty
  (`db.py:723-727`). A deleted or edited default stays so. `spam` can
  never be deleted, so the table never becomes empty again.
- Creation (`POST /api/tags`):
  - The name is 1 to 40 characters and the description 1 to 500, both
    trimmed.
  - The colour is `#rrggbb`, lowercased, and defaults to `#868e96`.
  - The name is unique ignoring case (`casefold`), with accents kept.
    On a clash the API answers 409.
  - The key is derived once from the name. The reserved key `inconnu`
    is skipped.
- Update (`PUT /api/tags/{key}`) changes the name, the description and
  the colour, never the key. Stored mails, provider labels
  (`Mailbot/<key>`) and rules are untouched. The changes apply to the
  next classifications. An update that changes nothing writes no audit
  entry and publishes no event (#26).
- Deletion (`DELETE /api/tags/{key}`) is checked in this order:
  1. an unknown key answers 422;
  2. `spam` answers 409;
  3. a tag used by a rule (its target or a `category` condition)
     answers 409.

  The mails carrying the tag keep the orphan key. Provider labels stay.
  `archive_categories` keeps the dead key.
- Order is creation order (`ORDER BY rowid`). It is also the order of
  the prompt and of the JSON schema's enum.
- `GET /api/tags` returns each tag with a `protected` flag, its mail
  count (outside the trash) and the names of the rules that use it,
  plus the rendered prompt.
- `POST /api/tags/{key}/reclassify` sends the tag's mails (at most
  1000) back to the classifier.
- Every change writes an audit row and publishes a `tags` bus event.
- Tests: only `tests/test_audit_api.py:136-171` covers create, update,
  reclassify and delete, through the audit rows. None of these is
  tested: key derivation, name uniqueness, the delete refusals, the
  seed.

## Approaches

- **A. Default tags store no text until edited** (chosen). A default
  tag stores its key and colour only. The client shows the translated
  name and description (`tag_default_<key>`,
  `tag_default_<key>_description`). The prompt uses an English text
  fixed in the domain. This follows the i18n decision (#62): the
  server produces no user-facing text, and switching the language
  translates the untouched defaults.
- **B. Seed English text.** Simpler: every tag has a stored name and
  description. But a French-speaking user would see English in the
  tags screen until they rewrote every default, and the i18n decision
  would be broken. Rejected.

## Decisions

### Kept from Mailbot

- The eight defaults (keys `important`, `personal`, `work`,
  `transaction`, `notification`, `newsletter`, `promotion`, `spam`)
  with Mailbot's colours, in that order.
- The seed runs once, when the table is empty. A deleted or edited
  default stays so.
- The key is derived once from the name (`TagKey::derive`, already in
  `domain`) and never changes. Renaming or changing the description or
  colour touches no stored mail and no provider label: it applies to
  the next classifications.
- Name rules: trimmed, 1 to 40 characters. The name is unique ignoring
  case, with accents kept (`TagName::same_as`, column `name_folded`).
  Description: trimmed, 1 to 500 characters. Colour: `#rrggbb`,
  lowercased, `#868e96` when omitted.
- `spam` can be renamed, never deleted.
- Creation order, with the seed first. There is no reordering. The
  classifier receives the tags in that order.
- `unknown` is reserved and never a tag (#63).

### Changed from Mailbot

- **Default text is not stored.** `Tag.name` and `Tag.description`
  become `Option`.
  - `None` is allowed for a default tag only. It means "the
    translated default".
  - `Tag::prompt_description()` returns the stored description or the
    English default text, for the classifier adapter (#19b).
  - The English defaults are a faithful translation of Mailbot's
    descriptions (`app/tags.py:14-29`), kept in `domain` next to
    `DEFAULT_TAG_KEYS`, with the default colours. They include the
    promotion rule: "a legitimate commercial mail from a brand the
    person subscribed to is a promotion, not spam".
  - A `PUT` with `name: null` or `description: null` resets a default
    tag to its translated text. On a tag the user created, `null`
    answers 422.
- **Name uniqueness compares stored names only.** The server does not
  know translations, so a user tag named "Travail" can sit beside the
  untouched default `work` shown as "Travail" in French. The client may
  warn later.
- **The mails of a deleted tag are re-filed** (#63 left this here).
  - `DELETE /tags/{key}?move_to=<key>` moves them to another live tag.
  - Without `move_to`, their category becomes `NULL` ("indexed without
    AI"), so the reclassify feature can pick them up later.
  - Either way it happens in the same transaction as the deletion.
  - `move_to` equal to the deleted key, unknown, or `unknown` answers
    422.
  - Provider labels already on those mails are left to #16 and #22,
    which decide how labels are written and replaced.
- **A default key is never given to a user tag**, even after the
  default was deleted: `is_default` goes by key.
- **A tag in `ARCHIVE_CATEGORIES` cannot be deleted** (409
  `tag_in_use`). Mailbot left a dead key in the setting. The use case
  receives the archive set from `SpamPolicy` as a value.
- **Errors.**
  - An unknown key answers 404 `not_found` (Mailbot: 422).
  - The conflicts get their own codes, translated by the client:
    `tag_name_taken`, `tag_protected` and `tag_in_use`, all 409.
  - Invalid fields answer 422 `invalid_request`, with the `TagError`
    code as the message.
- **Event.** Each write publishes `Event::TagsChanged`. It is a new
  variant of the existing `domain::Event`, carried by the existing bus
  and sent on the existing SSE route as `EventDto::TagsChanged`, the way
  `SettingsChanged` is.

### Left to later issues

- **The "used by a rule" refusal** goes to the rules engine (#44):
  rules do not exist yet. #44 adds the check to `DeleteTag` and the
  rule names to `TagDto`.
- **Reclassifying a tag's mails** (`POST /tags/{key}/reclassify`) needs
  the classifier adapter and the "process a mail" use case: #49, after
  #19b and #22. It also picks up the `NULL` mails a deletion leaves.
- **The audit of tag changes**, with Mailbot's rule of no row for a
  no-op update, goes to #26. A comment on #26 records it.
- **The rendered prompt in `GET /tags`** comes with #19b.

### Dropped

- Import and export of tags (Mailbot's import handler): not planned
  here.

## Design

### Domain (`domain/src/tag.rs`)

- `Tag { key, name: Option<TagName>, description: Option<TagDescription>, color }`.
- `Tag::is_default()` is true when the key is in `DEFAULT_TAG_KEYS`.
- `Tag::can_delete()` is unchanged.
- `Tag::prompt_description()` is defined above.
- `default_tags() -> Vec<Tag>` gives the eight defaults, with no name
  and no description, in order.
- A constructor or check refuses `None` text on a non-default key.

### Port (`ports`)

`TagRepository`, using `async_trait` like the other repositories:

- `list` (creation order);
- `find(key)`;
- `insert(tag, at)`, which reports a folded-name clash as a distinct
  error;
- `update(tag)`, which reports the same clash;
- `delete(key, move_to: Option<&TagKey>)`, which deletes the tag and
  re-files its mails in one transaction;
- `seed_if_empty(tags, at)`, where the emptiness check and the inserts
  run in one transaction;
- `count_mails()` per key, where `location <> 'trash'`. `ListTags`
  merges it with `list`. The two reads need not be one snapshot: a
  count can be a moment old.

The exact signatures are left to the plan.

### SQLite

- **Migration `0005_tags_nullable_text.sql`** rebuilds `tags`. The
  table is empty, so nothing needs copying.
  - `name`, `name_folded` and `description` become nullable. SQLite's
    `UNIQUE` lets several `NULL` names coexist.
  - A `CHECK` keeps `name` and `name_folded` both set or both `NULL`.
  - A `position INTEGER NOT NULL UNIQUE` column holds the creation
    order, written as `max + 1` in the insert's transaction. The seed
    writes 1 to 8 in `DEFAULT_TAG_KEYS` order. Its `rowid` is not used:
    it can be renumbered by `VACUUM` on a table with a text primary
    key. (Builder's call.)
- `impl TagRepository for Store`.
  - The delete and the re-filing (`UPDATE mails SET category = ?`, or
    `NULL`, `WHERE category = ?`) run in one transaction.
  - `name_folded` is written by the code (`to_lowercase`).

### Use cases (`application/src/tags/`)

| Use case | What it does |
|---|---|
| `SeedTags` | Runs at startup in `app`, before serving. Seeds the defaults when the table is empty. |
| `ListTags` | Returns the tags with their mail counts. |
| `CreateTag` | Derives the key from the live keys, then inserts. |
| `UpdateTag` | Updates name, description and colour. |
| `DeleteTag` | Checks the tag exists, `can_delete`, the archive set and `move_to`, then deletes. `move_to` may be any live tag other than the deleted one, a default with no text included. |

- The name clash check compares with the other tags' stored names
  only, never the tag itself. A `None` name is never checked.
- `ARCHIVE_CATEGORIES` is environment configuration, read once at
  startup, so the archive check does not race with the delete.
- Each one publishes `TagsChanged` after a successful write.
- Errors are a `TagUseCaseError`: `NotFound`, `NameTaken`, `Protected`,
  `InUse`, `Invalid(TagError)` and `Repository`.
- An `InMemoryTags` fake goes in `application/src/testing.rs`.

### HTTP (`http/src/tags.rs`)

```text
GET    /api/v1/tags                       → 200 [TagDto]
POST   /api/v1/tags                       → 201 TagDto
       { name, description, color? }
PUT    /api/v1/tags/{key}                 → 200 TagDto
       { name: string|null, description: string|null, color }
DELETE /api/v1/tags/{key}?move_to=<key>   → 204

TagDto {
  key, name: string|null, description: string|null, color,
  is_default, deletable, mail_count
}
```

- `PUT` replaces the whole tag. `name`, `description` and `color` are
  all required, and `name` and `description` may be `null`. A missing
  field answers 422: the DTO tells a missing field from `null`.
- Every route requires the device token.
- The new `ErrorCode` variants are added to the contract and its tests.
- `api/openapi.json` is regenerated, and the client's generated types
  with it.
- Client messages: the `tag_default_<key>` and
  `tag_default_<key>_description` keys go into `en.json` and `fr.json`,
  because the API now exposes them. Mailbot's French text is used for
  `fr.json`.

### App

`SeedTags` runs at startup. `DeleteTag` receives
`config.spam.archive`. `Deps` gains `tags`, and `AppState` gains the
use cases.

## Tests

- **Domain.**
  - `default_tags` gives the eight keys in order, with no text.
  - `None` text is refused on a user key.
  - `prompt_description` falls back to the English default.
  - `is_default` holds.
- **SQLite.**
  - Seed on an empty table, and no seed on a non-empty one.
  - A folded-name clash is reported on insert and on update, including
    a different case.
  - Several `NULL` names are accepted.
  - `list` returns creation order.
  - Delete with `move_to` re-files the mails. Delete without it sets
    them to `NULL`.
  - `count_mails` skips the trash.
- **Use cases.**
  - Create derives `-2` on a key clash and skips `unknown` (a tag named
    "Unknown" gets `unknown-2`).
  - Update keeps the key, and a case-only rename of the same tag is
    accepted.
  - Resetting a default works. A user tag with `null` is refused.
  - Deleting `spam` answers `Protected`. A tag in the archive set
    answers `InUse`.
  - An invalid `move_to` (itself, unknown or `unknown`) is refused.
  - An unknown key answers `NotFound`.
  - Each write publishes `TagsChanged`, and a refused one does not.
- **HTTP.** Status codes and error codes for each case above, the DTO
  shape, and an auth check on every route.

## Non-goals

- A client screen (#77 first).
- Rules (#44), reclassification (#49) and audit (#26): see "Left to
  later issues".
- Syncing tag names or colours to provider labels. Mailbot never did,
  and the label is the key.

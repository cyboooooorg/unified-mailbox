# Classifier Port Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use
> superpowers:subagent-driven-development (recommended) or
> superpowers:executing-plans to implement this plan task-by-task. Steps
> use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Add the provider-neutral `Classifier` port (#19a): the answer
validation in `domain`; the request, outcomes, usage types, errors and
trait in `ports`; and a scripted fake in `application/src/testing.rs`.

**Architecture:** Adapters parse the model's output into an untrusted
`ClassifierAnswer`; a pure `Classification::from_answer` in `domain`
validates it against the live tags. The port returns
`Result<ClassifierOutcome, ClassifierError>`, where an outcome is a
classification or a "no answer" (refused, truncated), both with `Usage`.
No I/O, no adapter.

**Tech Stack:** Rust 2024, `thiserror`, `chrono`, `async-trait`, `tokio`
(dev only, `application`).

**Spec:** `docs/superpowers/specs/2026-11-27-classifier-port-design.md`

## Global Constraints

- `domain` gains no dependency; `ports` gains none (it already has
  `async-trait`, `chrono`, `domain`, `thiserror`).
- Nothing in names, fields or doc comments is specific to Claude: say
  "the classifier", "the model".
- Error messages of domain enums are codes (`classifier_unknown_category`,
  `classifier_unknown_priority`), as for `TagError`.
- `Classification::TEXT_MAX_CHARS = 300`, counted in `char`s.
- `Billing` storage codes: `api`, `subscription` (migration `0001`).
- `Cost` is an exact `u64` amount of nano-dollars.
- Token usage, model and cost stay out of `domain` (domain model
  design): `Usage`, `Billing`, `Cost` live in `ports`.
- Test data is invented (`example.com` addresses).
- `mise run ci:server` passes at the end of Tasks 1 and 2, `mise run ci`
  (after `npm ci` in `client/`) at the end of Task 3.

## Review Focus

- A category differing only by case (`Spam` for `spam`) is rejected:
  exact match, as the JSON schema enum in Mailbot. Test in Task 1.
- An empty tag list rejects every answer with `UnknownCategory`, it does
  not panic. Test in Task 1.
- A whitespace-only `summary` becomes `""` and is accepted (Mailbot
  accepted any string). Test in Task 1.
- Cutting at 300 characters happens after the trim, and the cut text is
  trimmed at its end again, so no trailing space is stored. Test in
  Task 1.
- `ScriptedClassifier` with an empty queue returns `Failed`, never
  panics, so a use case test that calls it once too often fails on an
  assertion. Test in Task 3.

---

### Task 1: Validate the classifier's answer in `domain`

**Files:**

- Modify: `server/crates/domain/src/classification.rs` (types after
  `Classification`, tests in the existing `mod tests`)
- Modify: `server/crates/domain/src/lib.rs:10` (crate doc line
  "what Claude says about a mail" → "what the classifier says about a
  mail")

**Interfaces:**

- Consumes: `Tag`, `TagKey` (`tag.rs`), `Priority::from_code`,
  `SpamConfidence::clamped`.
- Produces:
  - `pub struct ClassifierAnswer { pub category: String, pub priority:
    String, pub needs_reply: bool, pub is_phishing: bool, pub
    spam_confidence: i64, pub summary: String, pub reason: String }`
    (Clone, Debug, PartialEq, Eq).
  - `impl Classification { pub const TEXT_MAX_CHARS: usize = 300;
    pub fn from_answer(answer: ClassifierAnswer, tags: &[Tag]) ->
    Result<Classification, AnswerError> }`.
  - `pub enum AnswerError { UnknownCategory, UnknownPriority }`
    (Clone, Copy, Debug, PartialEq, Eq, thiserror; messages
    `classifier_unknown_category`, `classifier_unknown_priority`).
  - `pub enum NoAnswer { Refused, Truncated }` (Clone, Copy, Debug,
    PartialEq, Eq, Hash).

- [ ] **Step 1: Write the failing tests** in `classification.rs`'s
  `mod tests`, with a helper `tags()` building two tags `spam` and
  `work` (`TagKey::from_stored`, `TagName::parse`,
  `TagDescription::parse`, `Color::default_color()`) and a helper
  `answer()` returning a valid
  answer (`category: "work"`, `priority: "normal"`,
  `spam_confidence: 10`, `summary: "A meeting request."`,
  `reason: "Asks for a slot."`):

  - `valid_answer_becomes_a_classification`: every field carried over,
    `category.as_str() == "work"`.
  - `category_outside_the_tags_is_rejected`: `"news"` →
    `Err(AnswerError::UnknownCategory)`.
  - `reserved_key_is_rejected`: `"unknown"` → `UnknownCategory`.
  - `category_case_must_match`: `"Spam"` → `UnknownCategory`.
  - `no_tags_rejects_every_category`: `from_answer(answer(), &[])` →
    `UnknownCategory`.
  - `unknown_priority_is_rejected`: `"haute"` (Mailbot's French code)
    → `Err(AnswerError::UnknownPriority)`.
  - `confidence_from_the_model_is_clamped`: `-5` → 0, `250` → 100.
  - `texts_are_trimmed`: `"  A meeting.\n"` → `"A meeting."`; `"   "`
    → `""` (accepted).
  - `long_texts_are_cut_on_a_character_boundary`: summary
    `" " + "é".repeat(301)` → 300 chars, all `é`; reason
    `"a".repeat(299) + " " + "b"` → `"a".repeat(299)` (cut then
    end-trimmed).

- [ ] **Step 2: Run them to verify they fail**

  Run: `cargo test -p domain classification`
  Expected: compile errors, `ClassifierAnswer` / `from_answer` not found.

- [ ] **Step 3: Implement** the types and `from_answer` as in
  Interfaces. Category: `tags.iter().find(|t| t.key.as_str() ==
  answer.category)`, cloning the found `TagKey`. Text rule, one private
  helper used for `summary` and `reason`: `trim()`, take the first
  `TEXT_MAX_CHARS` chars, `trim_end()`. Replace "Claude" with "the
  classifier" in every doc comment of `classification.rs` (module,
  `SpamConfidence`, `Classification` and its `summary` and `reason`
  fields); doc
  `ClassifierAnswer` as untrusted output parsed by an adapter, and
  `NoAnswer` as stored as `Category::Unknown` by the use case.

- [ ] **Step 4: Run the tests**

  Run: `cargo test -p domain`
  Expected: PASS.

- [ ] **Step 5: Run `mise run ci:server`, then commit**

  ```bash
  git add server/crates/domain/src/classification.rs server/crates/domain/src/lib.rs
  git commit -m "feat(domain): validate a classifier answer against the live tags"
  ```

### Task 2: The `Classifier` port and its usage types

**Files:**

- Create: `server/crates/ports/src/classifier.rs` (types, trait, and a
  `#[cfg(test)] mod tests`)
- Modify: `server/crates/ports/src/lib.rs` (`pub mod classifier;`,
  `pub use classifier::*;`, and the doc list line
  ``- [`classifier`]: [`Classifier`], classifies one mail.``)

**Interfaces:**

- Consumes: `Classification`, `NoAnswer` (Task 1), `Tag`,
  `EmailAddress`, `Language` (all from `domain`).
- Produces (`ports/src/classifier.rs`):
  - `pub enum Billing { Api, Subscription }` with
    `pub fn as_code(self) -> &'static str` and
    `pub fn from_code(code: &str) -> Option<Self>` (Clone, Copy, Debug,
    PartialEq, Eq, Hash).
  - `pub struct Cost(u64)` with `pub fn from_nanodollars(nanodollars:
    u64) -> Self` and `pub fn nanodollars(self) -> u64` (Clone, Copy,
    Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Default).
  - `pub struct Usage { pub input_tokens: u64, pub output_tokens: u64,
    pub served_model: Option<String>, pub billing: Billing, pub cost:
    Option<Cost> }`.
  - `pub struct MailToClassify { pub sender: Option<EmailAddress>,
    pub sender_name: Option<String>, pub recipients: Vec<EmailAddress>,
    pub received_at: DateTime<Utc>, pub subject: String,
    pub has_unsubscribe: bool, pub body: String }`.
  - `pub struct ClassifyRequest { pub mail: MailToClassify, pub tags:
    Vec<Tag>, pub language: Language }`.
  - `pub enum ClassifierOutcome { Classified { classification:
    Classification, usage: Usage }, NoAnswer { kind: NoAnswer, usage:
    Usage } }` (the variant `NoAnswer` holds the domain type
    `domain::NoAnswer`).
  - `pub enum ClassifierError { Rejected { detail: String, usage:
    Option<Usage> }, Unavailable { detail: String, retry_at:
    Option<DateTime<Utc>> }, Failed { detail: String } }` (thiserror:
    `"classifier rejected the mail: {detail}"`,
    `"classifier unavailable: {detail}"`,
    `"classifier failed: {detail}"`).
  - `#[async_trait] pub trait Classifier: Send + Sync { async fn
    classify(&self, request: &ClassifyRequest) ->
    Result<ClassifierOutcome, ClassifierError>; }`.
  - Every struct and enum above, unless stated: Clone, Debug, PartialEq,
    Eq.

- [ ] **Step 1: Write the failing tests** — create `classifier.rs` with
  only its `mod tests` and add `pub mod classifier;` to `lib.rs`:
  - `billing_codes_round_trip`: `from_code(b.as_code()) == Some(b)` for
    both variants, `as_code` gives `"api"` and `"subscription"`, and
    `from_code("batch") == None` until batches exist.
  - `cost_keeps_nanodollars`:
    `Cost::from_nanodollars(100).nanodollars() == 100`.

- [ ] **Step 2: Run them to verify they fail**

  Run: `cargo test -p ports classifier`
  Expected: compile errors, `Billing` and `Cost` not found.

- [ ] **Step 3: Implement** the types and the trait as in Interfaces,
  above the tests. Doc comments carry the spec's meaning: `body` is
  plain text and whole (the adapter cuts it); `tags` are the live tags;
  `Rejected` is the mail's fault and carries usage when the service
  answered; `Unavailable` is the service's, with `retry_at` when it says
  when it comes back; `Failed` is unexpected and counted against the
  mail by the caller; `detail` never holds mail content or a secret;
  `cost` is `None` when the backend has no price.

- [ ] **Step 4: Run the tests**

  Run: `cargo test -p ports`
  Expected: PASS.

- [ ] **Step 5: Run `mise run ci:server`, then commit**

  ```bash
  git add server/crates/ports/src/classifier.rs server/crates/ports/src/lib.rs
  git commit -m "feat: add the classifier port and its usage types"
  ```

### Task 3: `ScriptedClassifier` fake

**Files:**

- Modify: `server/crates/application/src/testing.rs` (fake, plus a
  `#[cfg(test)] mod tests` at the end)

**Interfaces:**

- Consumes: `Classifier`, `ClassifyRequest`, `ClassifierOutcome`,
  `ClassifierError` (Task 2).
- Produces:
  - `pub struct ScriptedClassifier` (Debug, Default) with
    `pub fn new() -> Self`,
    `pub fn push(&self, result: Result<ClassifierOutcome,
    ClassifierError>)`,
    `pub fn requests(&self) -> Vec<ClassifyRequest>`;
  - `impl Classifier for ScriptedClassifier`: records the request, pops
    the oldest queued result, or returns `ClassifierError::Failed {
    detail: "no scripted result".into() }` when the queue is empty.

- [ ] **Step 1: Write the failing tests** (`#[tokio::test]`), with a
  helper `request(language: Language) -> ClassifyRequest` (sender
  `EmailAddress::parse("alice@example.com")`, one tag `work` built as in
  Task 1, invented subject and body) and a helper `usage()` (`Billing::Api`,
  `cost: None`):
  - `scripted_classifier_returns_results_in_order`: push
    `Ok(ClassifierOutcome::NoAnswer { kind: NoAnswer::Refused, usage:
    usage() })` then `Err(ClassifierError::Unavailable { .. })`, two
    calls return them in that order.
  - `scripted_classifier_records_requests`: after one call with
    `language: Language::Fr`, `requests()` has one request whose
    language is `Fr` and whose tags equal the ones sent.
  - `scripted_classifier_fails_when_empty`: a call on a new fake
    returns `Err(ClassifierError::Failed { .. })`.

- [ ] **Step 2: Run them to verify they fail**

  Run: `cargo test -p application scripted_classifier`
  Expected: compile error, `ScriptedClassifier` not found. (`testing`
  is compiled under `cfg(test)`, no feature needed.)

- [ ] **Step 3: Implement** with `Mutex<VecDeque<…>>` for the queue and
  `Mutex<Vec<ClassifyRequest>>` for the log, as the other fakes.

- [ ] **Step 4: Run the tests**

  Run: `cargo test -p application scripted_classifier`
  Expected: PASS.

- [ ] **Step 5: Run `npm ci` in `client/`, then `mise run ci`, then commit**

  ```bash
  git add server/crates/application/src/testing.rs
  git commit -m "test: add a scripted classifier fake"
  ```

## Documentation

- The spec is the design record. No README, configuration or API change
  in this branch (configuration comes with #19b).
- `docs/superpowers/specs/2026-11-19-domain-model-design.md` needs no
  change: it already says a refusal has no `Classification` (#63) and
  keeps token usage out of the domain, which this plan follows.
- Doc comments of the new public types and of `classification.rs` and
  `domain/src/lib.rs` (Task 1) are the code documentation.

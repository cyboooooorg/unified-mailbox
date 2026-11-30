# Classifier port

Issue: #19, first part (19a: the port, no adapter). Related: #62 (i18n,
classifier contract), #63 (`Category::Unknown`), #19b (Claude API
adapter, same issue), #20 (Claude Code CLI adapter), #21 (resilience and
budget), #71 (OpenAI-compatible adapter), #22 (process a mail), and the
history issues #50 and #31.

## Intent

The sort needs a classifier the use cases can call without knowing which
model answers. Three adapters are planned (Claude API, Claude Code CLI,
an OpenAI-compatible server for local models), so the port, its input
and its outcomes carry nothing specific to one provider. This step adds
only the types and the trait, with no I/O: the adapters come next.

## Mailbot's behavior (reference)

From `app/classifier.py`, `app/claude_code.py`, `app/worker.py` and
their tests:

- One call per mail: `classify(mail, tags) -> Classification | None`
  (`classifier.py:186`). Batches exist only for the history backfill
  (`classifier.py:200-233`).
- What the model sees (`classifier.py:264-278`): sender name and
  address, recipients, date, subject, whether an unsubscribe link
  exists, the body cut to `MAX_BODY_CHARS` (default 2000). Not sent:
  headers, attachments, DMARC, known-sender status, account.
- The live tags (key, name, description) are read on every call
  (`classifier.py:36-42`). The JSON schema restricts `category` to their
  keys; nothing checks it after parsing.
- `parse` (`classifier.py:236-254`) returns `None` for a refusal and for
  a truncated answer (`max_tokens`) alike; only the log tells them
  apart. `spam_confidence` is clamped to 0..100. `summary` (one
  sentence, 120 characters) and `reason` (15 words) limits are asked,
  not enforced.
- Errors fall in three groups (`classifier.py:66-89`, `worker.py:296-329`,
  `worker.py:500-521`):
  - mail errors (unparseable answer, 400/413/422): the mail is indexed
    without AI at once, no pause;
  - service errors (network, 429, overloaded, 503, authentication,
    exhausted credit, subscription limit with its end time): pause with
    backoff, the mail is not counted and is retried later;
  - unexpected errors (500): pause, and the mail is counted; after 3
    tries it is indexed without AI.
- Usage: input and output tokens, the served model (server-side
  fallback), `subscription` for the CLI. Cost is computed by the worker
  with the price of the *requested* model, and only for a successful
  classification: a refusal's tokens are never counted
  (`worker.py:327`).
- The CLI maps an exhausted structured-output retry to `max_tokens`,
  hence to a refusal (`claude_code.py:164-169`).

## Approaches

- **A. The port returns a validated outcome** (chosen).
  `classify` returns either a `Classification` or a "no answer"
  (refused or truncated), each with its usage, or an error from one of
  three kinds. Checking the model's answer (live category, known
  priority, clamped score, trimmed text) is one pure function in
  `domain`, shared by every adapter.
- B. The adapter returns a raw draft and the use case validates it:
  thinner port, but the category check leaves the adapter (against
  #63) and every caller must remember to validate.
- C. One enum for every outcome, errors included: `?` no longer
  separates failures from normal outcomes.

## Decisions

### Kept from Mailbot

- One call per mail, on the same fields: sender name and address,
  recipients, date, subject, unsubscribe link present, body as text. No
  DMARC, known-sender status or account in the input.
- The live tags (key, name, description) are passed on every call.
- The three error kinds, with the same meaning: `Rejected` (the mail's
  fault), `Unavailable` (the service's, with an optional end time),
  `Failed` (unexpected, counted against the mail by #21).
- `spam_confidence` is clamped to 0..=100.

### Changed from Mailbot

- The input carries `language: Language` (#62).
- A category outside the live tags, or an unknown priority, is a
  `Rejected` error for that mail, never a stored orphan (#63).
- A truncated answer is `NoAnswer::Truncated`, distinct from
  `NoAnswer::Refused`. Both are stored as `Category::Unknown` by #22,
  each with its own reason.
- A structured-output failure (the CLI's exhausted retries, an
  unparseable answer) is `Rejected`, not a refusal.
- Usage is returned with every answer, refusals and truncations
  included, and with `Rejected` when the service did answer: those
  tokens were billed, so #21 counts them in the budget.
- The cost is computed by the adapter with the price of the *served*
  model, and is optional: a local model has none (#71).
- `summary` and `reason` are trimmed and cut at 300 characters (on a
  character boundary) instead of being trusted; an over-long text is
  not a reason to reject the mail.
- Nothing in the port is specific to Claude: names, fields and errors
  are provider-neutral.

### Dropped or moved

- Batches (history backfill at half price): a separate method or port,
  with #50 or #31.
- Switching backend without a restart: the backend is chosen at
  startup from the configuration (#12).
- Prompt, fencing, JSON schema, body truncation, configuration
  (`CLASSIFIER_BACKEND`, model, effort, `MAX_BODY_CHARS`) and the
  secret wrapper type: #19b. The prompt, fencing and schema go in a
  shared crate (`adapters/classifier-prompt`) so #20 and #71 reuse
  them and their injection tests.

## Design

### `domain`

In `classification.rs`, next to `Classification`:

- `ClassifierAnswer`: the model's answer as parsed by an adapter, still
  untrusted — `category: String`, `priority: String`, `needs_reply`,
  `is_phishing`, `spam_confidence: i64`, `summary: String`,
  `reason: String`.
- `Classification::from_answer(answer, tags: &[Tag]) ->
  Result<Classification, AnswerError>`:
  - `category` must equal the key of one of `tags` (exact match), else
    `AnswerError::UnknownCategory`. The reserved key `unknown` is never
    a tag key, so it is rejected too.
  - `priority` goes through `Priority::from_code`, else
    `AnswerError::UnknownPriority`.
  - `spam_confidence` goes through `SpamConfidence::clamped`.
  - `summary` and `reason` are trimmed, then cut to
    `Classification::TEXT_MAX_CHARS = 300` characters.
- `AnswerError`: thiserror enum, messages are codes
  (`classifier_unknown_category`, `classifier_unknown_priority`), as
  for `TagError`.
- `NoAnswer { Refused, Truncated }`.

### `ports`

New `classifier.rs`, re-exported from `lib.rs`. Usage types live here,
not in `domain`: the domain model design already keeps token usage and
model out of the domain as a classifier port concern
(`2026-11-19-domain-model-design.md`).

- `Usage { input_tokens: u64, output_tokens: u64, served_model:
  Option<String>, billing: Billing, cost: Option<Cost> }`.
  - `Billing { Api, Subscription }`, with the storage codes of
    migration `0001` (`api`, `subscription`). `Batch` comes with
    batches; #71 adds what a local model needs, migration included.
  - `Cost`: an exact amount in nano-dollars (`u64`), so per-token
    prices such as 0.10 USD per million tokens stay integers. (Our
    call.)

- `MailToClassify { sender: Option<EmailAddress>, sender_name:
  Option<String>, recipients: Vec<EmailAddress>, received_at:
  DateTime<Utc>, subject: String, has_unsubscribe: bool, body: String }`.
  The body is plain text, whole: the adapter cuts it.
- `ClassifyRequest { mail: MailToClassify, tags: Vec<Tag>, language:
  Language }`.
- `ClassifierOutcome`:
  - `Classified { classification: Classification, usage: Usage }`;
  - `NoAnswer { kind: NoAnswer, usage: Usage }`.
- `ClassifierError` (thiserror):
  - `Rejected { detail: String, usage: Option<Usage> }`;
  - `Unavailable { detail: String, retry_at: Option<DateTime<Utc>> }`;
  - `Failed { detail: String }`.
  `detail` is for logs: never mail content, never a secret.
- The trait, `#[async_trait]` like the other ports:

  ```rust
  #[async_trait]
  pub trait Classifier: Send + Sync {
      async fn classify(
          &self,
          request: &ClassifyRequest,
      ) -> Result<ClassifierOutcome, ClassifierError>;
  }
  ```

### `application/src/testing.rs`

`ScriptedClassifier`: returns queued results in order, records the
requests it received (to check the language and tags passed), and
returns `Failed` when the queue is empty.

## Tests

- `from_answer`: valid answer; category outside the tags; `unknown`;
  priority `haute` (Mailbot's French code) rejected; confidence -5 and
  250 clamped (Mailbot, `tests/test_claude_code.py:58`); summary and
  reason trimmed; a 301-character text with multibyte characters cut
  to 300 characters without splitting one.
- `ScriptedClassifier`: order of results, recorded requests, empty
  queue.
- No adapter, no network.

## Non-goals

- Any adapter, the prompt, configuration (#19b, #20, #71).
- Backoff, retries, budget (#21).
- Storing a classification or a refusal, the stored reason (#22).
- Batches (#50, #31).

## Left to the builder

- Module and file names inside `domain` and `ports`, beyond those
  named here.
- Doc comments: the existing ones in `classification.rs` say "Claude";
  the new types say "the classifier".

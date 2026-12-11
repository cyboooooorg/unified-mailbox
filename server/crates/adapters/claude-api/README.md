# claude-api

The classifier adapter over the Claude Messages API. This part holds the
models the adapter accepts, the effort levels and the exact price table;
the Messages API request (body and headers); and `ClaudeApiClassifier`,
which implements `ports::Classifier` over HTTP.

## Prerequisites

An Anthropic API key, passed in `ClaudeApiConfig::api_key` by `app`. The
crate reads no file and no environment variable. The caller provides a
Tokio runtime.

## Usage

```rust
use claude_api::{ClaudeModel, Effort};

// let classifier = ClaudeApiClassifier::new(config, clock)?;
// let outcome = classifier.classify(&request).await;
let model = ClaudeModel::from_str_exact("claude-haiku-5-5").unwrap();
assert_eq!(model.as_str(), "claude-haiku-5-5");
assert_eq!(Effort::DEFAULT, Effort::Low);
```

## Configuration

`ClaudeApiConfig` is built once by `app` and passed down as values:

| Field | Meaning | Default |
| --- | --- | --- |
| `api_key` | `Option<Secret>`; `Debug` never shows it | none |
| `model` | `ClaudeModel` | Haiku 5.5 |
| `effort` | `Effort` | `low` |
| `max_body_chars` | mail body length sent to the model | 2,000 |
| `base_url` | API origin (`DEFAULT_BASE_URL`) | `https://api.anthropic.com` |
| `timeout` | per request (`DEFAULT_TIMEOUT`) | 60 s |

`ClaudeModel` and `Effort` live in `classifier-prompt` (shared with the
Claude Code adapter) and are re-exported from this crate. They parse exact, case-sensitive strings.

## Request

The body carries the system prompt (cached with an ephemeral
`cache_control`), the fenced mail, a JSON schema output format and the
effort, with `max_tokens` 4096. It sets no `temperature` and no
`thinking`. For Sonnet and Opus it adds `"fallbacks": "default"` and the
`anthropic-beta: server-side-fallback-2026-07-01` header. Headers also
hold `anthropic-version: 2026-10-21`; `x-api-key` is marked sensitive.

## Pricing

Cost is computed in integer nano-dollars (`ports::Cost`), never floats,
from the `usage` the API returns and the model it reports having served.

| Model | Input | Output | Cache write | Cache read |
| --- | --- | --- | --- | --- |
| Haiku 5.5, prompt up to 100,000 | 100 | 500 | 125 | 10 |
| Haiku 5.5, prompt above 100,000 | 500 | 2,500 | 625 | 50 |
| Sonnet 5.5 | 2,000 | 10,000 | 2,500 | 100 |
| Opus 5.5 | 4,000 | 20,000 | 5,000 | 200 |

Rates are nano-dollars per token. The prompt is input plus cache write
plus cache read tokens. A dated snapshot (`claude-haiku-5-5-20261001`)
uses its model's row. An unknown served model is priced at the highest
rates (Opus) and logs a warning.

## Outcomes and errors

`ClaudeApiClassifier::new(config, clock)` builds one HTTP client with
the configured timeout and returns `ClientBuildError` if it cannot. `classify` posts to `{base_url}/v1/messages`.
Before any request: no key gives a permanent `Unavailable` (`anthropic_api_key_missing`),
no tags gives `Failed` (`classifier_no_tags`).

On a 200, `usage` sums input, cache write and cache read tokens, takes
the served model from the response and prices it (`Billing::Api`).

| `stop_reason` | Result |
| --- | --- |
| `end_turn` | first text block, parsed and checked against the tags: `Classified` |
| `refusal` | `NoAnswer::Refused` |
| `max_tokens` | `NoAnswer::Truncated` |
| anything else | `Rejected` with usage, detail `claude_stop_<reason>` |

An `end_turn` without text (`claude_no_text`), with an unparsable answer
or a category outside the tags is `Rejected` with the billed usage.

`Unavailable` carries `permanent`: true when the key, the account or the
credit must change (a missing key, 401, 403, the credit balance), false
otherwise. The gate pauses either way.

| Failure | Result |
| --- | --- |
| no connection, timeout | `Unavailable`, no `retry_at` |
| 400 mentioning the credit balance | `Unavailable`, permanent |
| 400, 413, 422 | `Rejected`, no usage |
| 401, 403 | `Unavailable`, permanent, `retry_at` from `retry-after` |
| 429, 503, 529 | `Unavailable`, `retry_at` from `retry-after` |
| other status | `Failed` |
| unreadable 200 | `Failed` (`claude_response_unreadable`) |

`retry-after` in integer seconds is added to the clock's now; an HTTP
date is used as is; anything else gives no `retry_at`. `detail` is
`http <status> <error type>` (or `http <status>`) and never holds mail
content or the key. `Debug` of the classifier shows the model and effort
only.

## Testing

Unit tests cover the request and the price table. `tests/http.rs` runs
the classifier against a local `wiremock` server on `127.0.0.1`, with
invented response bodies in `tests/fixtures/` and a fixed clock: no test
reaches the network or a real key.

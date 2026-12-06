# claude-code

The classifier adapter over the Claude Code CLI (`claude -p`), so that a
subscription can pay for classification instead of an API key. This part
holds the configuration and the pure reading of the CLI's `stream-json`
output; the process that runs the CLI comes in the next change.

## Prerequisites

The Claude Code CLI on the server and a long-lived token for it, both
passed in by `app` through `ClaudeCodeConfig`. The crate reads no file
and no environment variable.

## Usage

```rust
use claude_code::{ClaudeCodeConfig, DEFAULT_PROGRAM, DEFAULT_TIMEOUT};

assert_eq!(DEFAULT_PROGRAM, "claude");
assert_eq!(DEFAULT_TIMEOUT.as_secs(), 120);
```

`ClaudeModel` and `Effort` are shared with `claude-api` and re-exported
from `classifier-prompt`.

## Configuration

`ClaudeCodeConfig` is built once by `app` and passed down as values:

| Field | Meaning |
| --- | --- |
| `token` | `Option<Secret>`; `Debug` never shows it |
| `program` | the CLI program (`DEFAULT_PROGRAM`) |
| `model`, `effort` | `ClaudeModel` and `Effort` |
| `max_body_chars` | mail body length sent to the model |
| `home` | home directory given to the CLI |
| `search_path` | the `PATH` given to the CLI, read by `app` |
| `timeout` | per run (`DEFAULT_TIMEOUT`, 120 s) |

## Reading the stream

`Run::push` folds one stdout line at a time: the `init` line's
`apiKeySource`, `rate_limit_event` lines, the last assistant `error` and
the `result` line. Unknown and non-JSON lines are ignored.
`Step::Stop` is returned only for an `init` whose `apiKeySource` is
absent or not `none`: the CLI would bill an API key, so the process is
killed.

`outcome(run, tags)` maps the run to the port's result. `detail` holds
codes only, never mail content, stderr or the token.

| Run | Result |
| --- | --- |
| `init` source not `none` | `Unavailable` `claude_code_api_key_source` |
| rejected rate-limit event, or assistant error `rate_limit` | `Unavailable` `claude_code_usage_limit`, `retry_at` from `resetsAt` |
| assistant error `invalid_request` | `Rejected` `claude_code_invalid_request` |
| another assistant error | `Unavailable` `claude_code_<error>` |
| no `result` line | `Unavailable` `claude_code_no_result` |
| error `result`, status 400, 413, 422 | `Rejected` `claude_code_api_<status>` |
| error `result`, another status | `Unavailable` `claude_code_api_<status>`, or `claude_code_api_error` |
| `error_during_execution` | `Failed` `claude_code_execution` |
| `error_max_structured_output_retries`, `error_max_turns` | `Rejected` `claude_code_structured_output`, with usage |
| another error subtype | `Failed` `claude_code_<subtype>` |
| `stop_reason` `refusal` or `max_tokens` | `NoAnswer::Refused` or `Truncated` |
| no `structured_output` | `Rejected` `claude_code_structured_output`, with usage |
| `structured_output` | parsed and checked against the tags: `Classified`; a refused answer is `Rejected` with usage and the parse error code |

Usage: input is `input_tokens` plus cache creation and cache read
tokens, the served model is the `modelUsage` entry with the most output
tokens (the first on a tie), billing is `Subscription` and cost is
`None`.

## Testing

Unit tests read invented `stream-json` lines from `tests/fixtures/`: no
test runs the CLI or reaches the network.

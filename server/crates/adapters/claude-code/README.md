# claude-code

The classifier adapter over the Claude Code CLI (`claude -p`), so that a
subscription can pay for classification instead of an API key. Each mail
is one `claude -p` run: the CLI answers in `stream-json`, the adapter maps
the stream to the `Classifier` port.

## Prerequisites

The Claude Code CLI on the server and a long-lived token for it, both
passed in by `app` through `ClaudeCodeConfig`. The crate reads no file
and no environment variable.

## Usage

```rust
use std::path::PathBuf;
use std::sync::Arc;

use claude_code::{
    ClaudeCodeClassifier, ClaudeCodeConfig, ClaudeModel, DEFAULT_PROGRAM, DEFAULT_TIMEOUT,
    Effort,
};
use classifier_prompt::MaxBodyChars;
use ports::Secret;

let config = ClaudeCodeConfig {
    token: Some(Secret::new("invented-token".into())),
    program: PathBuf::from(DEFAULT_PROGRAM),
    model: ClaudeModel::DEFAULT,
    effort: Effort::DEFAULT,
    max_body_chars: MaxBodyChars::DEFAULT,
    home: PathBuf::from("/var/lib/unified-mailbox/claude"),
    search_path: Some("/usr/local/bin:/usr/bin:/bin".into()),
    timeout: DEFAULT_TIMEOUT,
};
// `clock` is an `Arc<dyn ports::Clock>`: it dates the use of the subscription.
let classifier = ClaudeCodeClassifier::new(config, Arc::clone(&clock));
// `classifier` implements `ports::Classifier`; `Debug` shows the model
// and effort only.
```

`subscription_usage` gives the use of the subscription over 5 hours and
7 days, read from the `rate_limit_event` lines of each run (their
`unifiedWindows`, or the single period older versions name). It is kept in
memory only: unknown until a mail is classified. A line that cannot be read
changes nothing.

`ClaudeModel` and `Effort` live in `classifier-prompt`, shared with
`claude-api`; `claude-code` uses them and re-exports them.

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

## What the CLI may do

The CLI runs with every extension point off:

```text
claude -p --output-format stream-json --verbose --input-format text
  --model <model> --effort <effort>
  --system-prompt <system prompt> --json-schema <output schema>
  --tools "" --setting-sources "" --strict-mcp-config
  --disable-slash-commands --no-session-persistence --max-turns 4
```

No tools, no settings files (so no `CLAUDE.md`, hooks or plugins of the
server user), no MCP servers, no slash commands, no session kept on disk.

The environment is cleared, then set to `PATH` (`search_path`, when
given; a bare `program` is looked up in it), `HOME` (`home`, also the
working directory), `CLAUDE_CODE_OAUTH_TOKEN`, `DISABLE_AUTOUPDATER=1`
and `CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC=1`. No `ANTHROPIC_API_KEY`
reaches the CLI, and an `init` line that reports any other key source
stops the run.

The mail goes through stdin only, rendered and fenced by
`classifier-prompt`, then stdin is closed. Arguments, readable by any
process in `/proc`, hold the tags and the schema, never mail content.
stderr is discarded and never logged.

The run is bounded by `timeout`. The process is killed when the time is
up, when the stream says it would bill an API key, and when the call is
dropped; none outlives its call. A timeout that comes after the
`result` line was read (stdout closed, the process slow to exit) keeps
that result; before it, the call is `claude_code_timeout`. The exit status is waited for but does
not change the result: a `result` line with a non-zero exit still
counts.

| Before or around the run | Result |
| --- | --- |
| no `token` | `Unavailable` (permanent) `claude_code_token_missing`, nothing started |
| no tags | `Failed` `classifier_no_tags`, nothing started |
| the program cannot start | `Unavailable` `claude_code_spawn` |
| `timeout` elapsed before a `result` line | `Unavailable` `claude_code_timeout` |

## Reading the stream

`Run::push` folds one stdout line at a time: the `init` line's
`apiKeySource`, `rate_limit_event` lines, the last assistant `error` and
the `result` line. Unknown and non-JSON lines are ignored.
`Step::Stop` is returned only for an `init` whose `apiKeySource` is
absent or not `none`: the CLI would bill an API key, so the process is
killed.

`Unavailable` is transient unless marked permanent: then its `permanent`
flag is set, meaning the token, the account or the credit must change
(the gate pauses either way).

`outcome(run, tags)` maps the run to the port's result. `detail` holds
codes only, never mail content, stderr or the token.

| Run | Result |
| --- | --- |
| `init` source not `none`, or no `init` line before the `result` | `Unavailable` (permanent) `claude_code_api_key_source` (fail closed) |
| rejected rate-limit event, or assistant error `rate_limit` | `Unavailable` `claude_code_usage_limit`, `retry_at` from `resetsAt` (none when it is not a valid Unix time) |
| assistant error `invalid_request` | `Rejected` `claude_code_invalid_request` |
| assistant error `authentication_failed` or `billing_error` | `Unavailable` (permanent) `claude_code_<error>` |
| another assistant error | `Unavailable` `claude_code_<error>` |
| no `result` line | `Unavailable` `claude_code_no_result` |
| error `result`, status 400, 413, 422 | `Rejected` `claude_code_api_<status>` |
| error `result`, status 401 or 403 | `Unavailable` (permanent) `claude_code_api_<status>` |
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

Unit tests read invented `stream-json` lines from `tests/fixtures/`;
`cli_2_1_334_classification.jsonl` follows, line by line, the shape of a
real run of CLI 2.1.334, with invented content.
`tests/cli.rs` runs `tests/fake-claude`, a shell script standing in for
the CLI: it records its arguments, environment, stdin and working
directory in its `HOME`, replays `stream.jsonl`, and can skip reading
stdin (`noread`), close stdout (`close_stdout`), sleep (`sleep`) or exit
with a given code (`exit`). It is committed executable. No test runs the real CLI or reaches the network.

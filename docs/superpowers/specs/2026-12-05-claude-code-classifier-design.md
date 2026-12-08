# Claude Code classifier

Issue: #20. Related: #19 (classifier port, 19a, and Claude API adapter,
19b), #21 (resilience and budget), #12 (configuration), #22 (process a
mail), #18 (sync), #34 (dashboard: Claude Code usage), #57
(deployment), #71 (OpenAI-compatible adapter).

## Intent

A second `Classifier` that runs the Claude Code CLI on the user's
Claude subscription instead of the paid API: no tools, no CLAUDE.md, no
stored session, no cost counted in the budget. When the subscription's
usage limit is reached, the adapter says until when, so `ClassifierGate`
pauses the sort until then instead of hammering the CLI.

Nothing calls the classifier yet (#22, #18); this step adds the adapter
and its configuration, chosen with `CLASSIFIER_BACKEND=claude-code`.

## Goals

- Crate `adapters/claude-code` (package `claude-code`) implementing
  `Classifier` by running `claude -p` once per mail and reading its
  stream-json output.
- The same prompt, fencing, schema and answer checks as the API
  adapter, from `classifier-prompt` and `Classification::from_answer`.
- A subscription limit becomes `Unavailable { retry_at }` with the
  limit's end time.
- `CLASSIFIER_BACKEND=claude-code`, `CLAUDE_CODE_OAUTH_TOKEN`,
  `CLAUDE_CODE_PATH` in the configuration.

## Non-goals

- Showing the subscription usage (warning, utilization) to the user:
  #34, see the comment left there. The end of a limit already shows as
  `paused_until` in `GET /api/v1/classifier/status`.
- The container image that ships the `claude` binary: #57 (comment left
  there).
- Web search (Mailbot's GDPR contact search): with the privacy module
  (#59).
- Batches: they do not exist with Claude Code.

## Anti-goals

- Mail content visible to other processes of the machine (command-line
  arguments are readable in `/proc`).
- The CLI reading the server user's own Claude configuration, CLAUDE.md,
  MCP servers, hooks or plugins, or keeping a session on disk.
- A call billed to an API key: the CLI must authenticate with the
  subscription token only.
- A CLI process left running after its call ended, timed out or was
  cancelled.

## Mailbot's behavior (reference)

From `app/claude_code.py`, `app/classifier.py:70-92`,
`app/worker.py:296-329`, `app/config.py:27,243`, `Dockerfile`,
`scripts/claude-token` and `tests/test_claude_code.py`:

- Mailbot does not spawn the CLI itself: it uses the Python package
  `claude-agent-sdk`, which bundles the binary and reads its stream of
  messages. Options (`claude_code.py:68-97`): `model`, `system_prompt`,
  `tools=[]`, `allowed_tools=[]`, `max_turns=4`, `effort`,
  `output_format` (the JSON schema), `setting_sources=[]`,
  `env={CLAUDE_CODE_OAUTH_TOKEN: token, ANTHROPIC_API_KEY: ""}`,
  `--no-session-persistence`. No working directory, no MCP option.
  `max_tokens`, betas and `fallbacks` are dropped.
- The answer is `ResultMessage.structured_output`, else the `result`
  text (`:147-183`). No schema check of its own; `classifier.parse` then
  treats a bad answer as a mail error.
- Subscription limits (`:100-126`): `RateLimitEvent.rate_limit_info`
  (`status`, `utilization`, `rate_limit_type`, `resets_at` as a Unix
  time). `status == "rejected"` gives the reset time; that, or an
  `AssistantMessage.error == "rate_limit"`, raises
  `ClaudeCodeUnavailable(retry_at)` before any other check. The last
  state is kept in memory for the dashboard (`usage_state`, `:43`).
- `total_cost_usd` is never read. Subscription calls add no spend
  (`worker.py:327`), but the budget check before each call
  (`worker.py:301-308`) applies to them too: once the month's API
  spend has reached `CLAUDE_BUDGET`, the subscription is blocked as
  well.
- Tokens: input is `input + cache_creation + cache_read`; the served
  model is the `model_usage` key with the most output tokens.
- Errors, in order (`:109-172`): no token → unavailable; the `init`
  message's `apiKeySource` other than `none` → unavailable, the call
  aborted before billing; binary missing or not starting → unavailable;
  non-zero exit → unavailable unless an error result was received;
  rate limit → unavailable with `retry_at`; assistant error
  `invalid_request` → mail error; any other assistant error
  (`authentication_failed`, `billing_error`, …) → unavailable; no
  result → unavailable; error result of subtype `success` → mail error
  for HTTP 400, 413, 422, unavailable otherwise;
  `error_during_execution` → unavailable; any other error subtype
  (`error_max_structured_output_retries`, `error_max_turns`) →
  `max_tokens`, hence a refusal.
- Timeout 120 s per call, start-up included (`:27,186-193`); the SDK
  is expected to clean the process up.
- Docker: the binary comes inside the pip package, unpinned. The token
  is made on the host with `claude setup-token` and read from `.env`.
  Choosing `claude_code` without a token is refused by the settings
  page.
- Not covered by its tests: the timeout, `ProcessError`,
  `billing_error`, `error_during_execution`, the 400/413/422 mapping, a
  `rate_limit` error without an event.

## Approaches

- **A. Spawn `claude -p --output-format stream-json` and read its lines
  (chosen).** The stream carries everything the adapter needs: the
  `init` message (authentication source), `rate_limit_event`, assistant
  errors and the final `result`. Anthropic ships no Rust SDK for Claude
  Code; the stream-json format is what the official SDKs read.
- B. `--output-format json` (one final object): simpler, but loses the
  `init` check and the rate-limit events, so a subscription limit would
  have no end time.
- C. A Python sidecar running `claude-agent-sdk`: a second runtime in
  the image and a process boundary to supervise, for no gain over A.

`--bare` (the CLI's minimal mode) cannot be used: it only authenticates
with `ANTHROPIC_API_KEY` and never reads the OAuth token (checked with
`claude --help`, 2.1.334). Isolation is done flag by flag and through
the environment instead.

## Decisions

### Kept from Mailbot

- One CLI run per mail; `--model`, `--effort`, the JSON schema, no
  tools, no setting sources, no session persistence, `--max-turns 4`.
- The `init` guard: an `apiKeySource` other than `none` stops the
  process at once (before the model is called) and is `Unavailable`.
- The 120 s timeout, start-up included.
- Token counts and served model computed as Mailbot did.
- No retry inside the adapter; `ClassifierGate` owns pauses (#21).
- `Billing::Subscription`; the budget never counts these calls (the
  gate already ignores non-API billing), but a budget already reached
  by API calls that month blocks them too, as in Mailbot.
- A missing token does not stop the server (same rule as the missing
  API key, #19b): startup warns, every call is `Unavailable` without
  spawning anything.

### Changed from Mailbot

- The mail goes to the CLI on **stdin**, never as an argument.
- The environment is **cleared**, then only these are set: `PATH` (the
  server's), `HOME` and the working directory both set to
  `DATA_DIR/claude-code/` (created `0700` at startup, empty of any
  user configuration), `CLAUDE_CODE_OAUTH_TOKEN`,
  `DISABLE_AUTOUPDATER=1`, `CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC=1`.
  `ANTHROPIC_API_KEY` is absent rather than blank. Mailbot let the SDK
  inherit the whole environment and ran in `/app`.
- `--strict-mcp-config` (no MCP server at all) and
  `--disable-slash-commands` (no skill or command), explicit rather than
  implied by "no setting sources".
- The child is killed when the call times out or its future is dropped
  (`kill_on_drop`), and reaped.
- A structured-output failure (`error_max_structured_output_retries`,
  `error_max_turns`, a success without `structured_output`, an answer
  `parse_answer` or `from_answer` refuses) is `Rejected` with its usage
  (port contract, #19a), not a refusal. The `result` text is never read
  as the answer.
- `stop_reason` `refusal` is `NoAnswer::Refused`, `max_tokens` is
  `NoAnswer::Truncated`, both with their usage.
- `error_during_execution` is `Failed` (decided with the user on
  2026-12-05): the gate pauses, and the mail is counted, indexed
  without AI at its third failure. Mailbot made it a service error,
  which could pause every mail forever because of one.
- `total_cost_usd` is ignored: `cost: None`, as the port fixes for a
  subscription (decided with the user on 2026-12-05, closing the open
  point of #20). Nothing would read a notional cost today; keeping it
  would need a field in `Usage` and a migration.
- The binary's path is configurable (`CLAUDE_CODE_PATH`); the image
  installs a pinned version (#57).
- The token is checked at startup (visible ASCII), like the API key.

### Dropped

- `usage_state` and the in-memory last rate-limit state: #34 owns the
  display; an `allowed_warning` event is only logged (`info`, with
  `rateLimitType` and `utilization`).
- Web search, `SEARCH_TIMEOUT`, `SEARCH_MAX_TURNS`: #59.
- `CLAUDE_AGENT_SDK_SKIP_VERSION_CHECK`: no SDK.

## Design

### Invocation

```text
{CLAUDE_CODE_PATH} -p
  --output-format stream-json --verbose
  --input-format text
  --model {CLAUDE_MODEL} --effort {CLAUDE_EFFORT}
  --system-prompt {system_prompt(tags, language)}
  --json-schema {output_schema(tags) as compact JSON}
  --tools "" --setting-sources "" --strict-mcp-config
  --disable-slash-commands --no-session-persistence --max-turns 4
stdin: render(mail, max_body_chars), then closed
```

`--verbose` is required by the CLI with `-p` and stream-json. The system
prompt and the schema hold tag keys, names and descriptions only, never
mail content, so they may be arguments. Empty `request.tags` is
`Failed("classifier_no_tags")` before spawning, as in the API adapter.

### Reading the stream

One JSON object per line on stdout; stderr is read and dropped (never
logged: it may echo input). A pure function folds the lines into a
`Run` summary, tested on its own:

| Line | Kept |
| --- | --- |
| `{"type":"system","subtype":"init", "apiKeySource": …}` | the source; other than `none` (or absent) → stop reading, kill, `Unavailable("claude_code_api_key_source")` |
| `{"type":"rate_limit_event","rate_limit_info":{…}}` | `status == "rejected"`: `retry_at` from `resetsAt` (Unix seconds, UTC; absent or invalid → none); `allowed_warning`: an `info` log |
| `{"type":"assistant", "error": …}` | the last `error` code |
| `{"type":"result", …}` | `subtype`, `is_error`, `stop_reason`, `structured_output`, `api_error_status`, `usage`, `modelUsage` |
| anything else, or a line that is not JSON | ignored |

Field names come from the CLI's stream-json output as the official
Agent SDKs read it. One real run with CLI 2.1.334 on a subscription
token (2026-12-08, an invented mail) confirmed them: `apiKeySource` is
`none`, the only tool is `StructuredOutput`, the answer comes as a
`StructuredOutput` tool call followed by its tool result, an `allowed`
rate-limit event precedes the result, and the result has
`stop_reason: "tool_use"` with `structured_output` set and nested
objects inside `usage` and `modelUsage`. The CLI started no child
process and stored no session. Test fixtures are invented lines in that
shape; `cli_2_1_334_classification.jsonl` mirrors the whole run.

### Mapping to the port

In this order (the first that applies wins):

| Run | Result |
| --- | --- |
| no token | `Unavailable("claude_code_token_missing")`, nothing spawned |
| spawn error (not found, permission) | `Unavailable("claude_code_spawn")` |
| timeout | kill; `Unavailable("claude_code_timeout")` |
| `init` source not `none`, or no `init` line before the `result` | `Unavailable("claude_code_api_key_source")` (fail closed: the guard is the barrier against an API-billed call; review ruling) |
| a `rejected` rate-limit event, or assistant error `rate_limit` | `Unavailable("claude_code_usage_limit", retry_at)` |
| assistant error `invalid_request` | `Rejected { usage: None }` |
| another assistant error (`authentication_failed`, `billing_error`, …) | `Unavailable("claude_code_{error}")` |
| no `result` line (crash, non-zero exit, closed stdout) | `Unavailable("claude_code_no_result")` |
| `is_error`, subtype `success`, `api_error_status` 400, 413 or 422 | `Rejected { usage: None }` |
| `is_error`, subtype `success`, another status | `Unavailable("claude_code_api_{status}")` |
| `is_error`, subtype `success`, no `api_error_status` | `Unavailable("claude_code_api_error")` (our call) |
| subtype `error_during_execution` | `Failed("claude_code_execution")` |
| subtype `error_max_structured_output_retries` or `error_max_turns` | `Rejected { usage: Some }` |
| another error subtype | `Failed("claude_code_{subtype}")` |
| success, `stop_reason` `refusal` | `NoAnswer::Refused` |
| success, `stop_reason` `max_tokens` | `NoAnswer::Truncated` |
| success, no `structured_output` | `Rejected { usage: Some }` |
| success, `structured_output` | serialized, `parse_answer`, `Classification::from_answer(…, &request.tags)`; a failure is `Rejected { usage: Some }`, else `Classified` |

`detail` holds codes only, never mail content, stderr or the token. A
non-zero exit code after a `result` line does not change the mapping.

### Usage

`input_tokens = input_tokens + cache_creation_input_tokens +
cache_read_input_tokens` (saturating), `output_tokens`,
`served_model` = the `modelUsage` key with the most `outputTokens`
(none when absent; on a tie, the first key in the line's order),
`billing: Subscription`, `cost: None`. A `result`
without `usage` gives zero tokens (our call: the run did happen).

### Crate `adapters/claude-code` (package `claude-code`)

Depends on `domain`, `ports`, `classifier-prompt`, `tokio` (with
`process`, `io-util`, `time`; the feature is added in this crate only),
`serde`, `serde_json`, `chrono`, `tracing`, `async-trait`. Dev:
`tempfile`, `application` (`testing`).

- `ClaudeCodeConfig { token: Option<Secret>, program: PathBuf, model:
  ClaudeModel, effort: Effort, max_body_chars: MaxBodyChars, home:
  PathBuf, timeout: Duration }`; `Debug` never shows the token;
  `timeout` defaults to 120 s and is not an environment variable.
- `ClaudeModel` and `Effort` are today in `claude-api`. Move them to
  `classifier-prompt` (pure, both adapters already depend on it) and
  re-export them from `claude-api` so its public API keeps them. The CLI
  accepts more efforts (`xhigh`, `max`); the list stays `low`, `medium`,
  `high` for both backends.
- `ClaudeCodeClassifier::new(config)` implements `Classifier` (no
  clock: nothing in the adapter reads the time).

### `app`

| Variable | Default | Check |
| --- | --- | --- |
| `CLASSIFIER_BACKEND` | `anthropic-api` | `anthropic-api` or `claude-code` |
| `CLAUDE_CODE_OAUTH_TOKEN` | none | secret; visible ASCII; optional (warn when missing with `claude-code`) |
| `CLAUDE_CODE_PATH` | `claude` | a bare name is looked up in `PATH` at each call; a path with a `/` is made absolute against the server's working directory at startup |

- `ClassifierConfig` gets a `ClaudeCode(ClaudeCodeConfig)` variant;
  `main.rs` matches on it. `ANTHROPIC_API_KEY` is still parsed (and
  checked) with `claude-code`, but not used; `CLAUDE_CODE_OAUTH_TOKEN`
  likewise with `anthropic-api`. A warning names only the variable the
  chosen backend misses.
- The `PATH` given to the CLI is the server's process `PATH`, read by
  `main.rs` only with the `claude-code` backend and passed in the
  adapter's configuration (no crate but `app` reads the environment).
  It is not a configuration variable: `.env` cannot set it, and a
  value that is not UTF-8 gives no `PATH` and a warning, never a
  startup error (review ruling).
- `DATA_DIR/claude-code/` is created `0700` at startup with the
  `claude-code` backend, and passed as an absolute path: `DATA_DIR`
  defaults to the relative `./data`, and a relative `HOME` would
  resolve again from inside the working directory (review ruling).
- The layering test is unchanged: `classifier-prompt` keeps no `tokio`.
- README configuration table and `.env.example`: the two variables,
  `claude-code` among the backends, how to get the token
  (`claude setup-token` on a machine with a browser), and that the
  budget does not apply to it.

### Image

No Dockerfile yet. #57 installs the native `claude` binary at a pinned
version in the image (not through npm), on the `PATH` or at
`CLAUDE_CODE_PATH`, writable `DATA_DIR`. Comment left on #57.

## Tests

No test runs the real CLI or reaches the network. Data is invented.

- Stream reader (pure), on invented JSONL fixtures: a classification
  (tokens summed, served model, `Subscription`, no cost); a refusal; a
  truncation; `error_max_structured_output_retries`; `error_max_turns`;
  a success without `structured_output`; a category outside the tags;
  an extra field in the answer; `rejected` with `resetsAt` (exact
  `retry_at`) and without; `allowed_warning` followed by a
  classification (still `Classified`); assistant `rate_limit` without
  an event; `invalid_request`; `authentication_failed`; error result
  400, 413, 422 and 529; `error_during_execution`; an unknown error
  subtype; an `init` with `apiKeySource` `ANTHROPIC_API_KEY`; no
  `result`; non-JSON and unknown lines ignored; `modelUsage` absent and
  with two models.
- Process, with a fake `claude`: each test writes a `#!/bin/sh` script
  in a `tempfile` directory that copies its arguments, environment and
  stdin into files, prints a fixture and exits with a given code.
  - the arguments (each flag above; the mail body absent from them);
    stdin equals `render(…)`;
  - the environment: token set, `ANTHROPIC_API_KEY` absent even when
    the test process has one, a variable of the test process absent,
    `HOME` and the working directory are the configured directory;
  - a non-zero exit with and without a `result` line;
  - a script that sleeps past a short test timeout: `Unavailable`, and
    the process no longer exists afterwards;
  - an `init` with an API key source followed by a sleep: answered at
    once, process killed;
  - a missing program: `Unavailable`, no panic;
  - no token: `Unavailable`, the script never ran (its marker file
    absent);
  - empty tags: `Failed`, the script never ran.
- `app` config: `claude-code` accepted; token blank → none; token with a
  control character refused without quoting it; the token never in an
  error or `Debug`; `CLAUDE_CODE_PATH` default and override; startup
  with `claude-code` and no token warns and starts (startup test).
- `classifier-prompt`/`claude-api`: the moved `ClaudeModel` and
  `Effort` tests keep passing where they move.

## Documentation

README configuration table, `.env.example`, a short README section on
using the subscription (getting the token, what the CLI is allowed to
do), CLAUDE.md layout unchanged (`claude-code/` already listed).

## Left to the builder

- Module and file names inside the crate.
- How the stream is read (line by line with `BufReader::lines`), as
  long as the `init` check acts before the rest of the stream is read.
- Log wording; the log never holds mail content, stderr or the token.

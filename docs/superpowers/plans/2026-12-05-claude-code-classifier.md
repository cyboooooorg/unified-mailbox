# Claude Code Classifier Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use
> superpowers:subagent-driven-development (recommended) or
> superpowers:executing-plans to implement this plan task-by-task. Steps
> use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A second `Classifier` that runs the Claude Code CLI
(`claude -p`, stream-json) once per mail on the user's subscription,
chosen with `CLASSIFIER_BACKEND=claude-code`.

**Architecture:** New adapter crate `claude-code`: a pure stream
reader (`Run`) folds the CLI's JSON lines, a pure mapping turns a `Run`
into the port's result, and a process layer spawns the CLI with a
cleared environment, writes the mail on stdin, enforces the timeout and
kills the child. `ClaudeModel` and `Effort` move to `classifier-prompt`
so both adapters share them. `app` parses the new variables and picks
the adapter.

**Tech Stack:** Rust 1.99, edition 2024, `tokio` (`process`, `io-util`,
`time`, in this crate only), `serde`/`serde_json`, `chrono`,
`tempfile` (dev).

**Spec:** `docs/superpowers/specs/2026-12-05-claude-code-classifier-design.md`

## Global Constraints

- No test runs the real CLI or reaches the network. Test data is
  invented (no real address, mail, token).
- No token in any `Debug`, `Display`, log line, error `detail` or
  `ConfigError` message. Never log mail content or the CLI's stderr.
- The mail (output of `render`) goes to the CLI on stdin only, never in
  an argument.
- `domain`, `ports`, `application` and `classifier-prompt` keep no
  `tokio` normal dependency (`app/tests/layering.rs`).
- New crate: `[lints] workspace = true`, metadata from the workspace,
  as `crates/adapters/claude-api/Cargo.toml`; a `README.md` like
  `crates/adapters/claude-api/README.md` (purpose, prerequisites,
  usage, configuration).
- `detail` strings are the codes of the spec's mapping table, verbatim.
- Each task ends with `mise run ci:server` green, then a commit with a
  Conventional Commits message (scope `claude`, `app` or none), ending
  with the session's attribution lines.

## Review Focus

- A CLI that prints the `init` line with a non-`none` `apiKeySource`
  and then keeps running must be answered at once and killed, never
  waited for to the timeout (Task 3 test
  `api_key_source_stops_the_run`).
- A CLI that hangs must be killed at the timeout and leave no process
  behind; the fake script uses `exec sleep` so its PID is the one the
  adapter kills (Task 3 test `timeout_kills_the_child`).
- The environment of the child must not carry `ANTHROPIC_API_KEY` or
  any variable of the server's environment (Task 3 test
  `environment_is_cleared`).
- A `structured_output` with an extra field, a category outside the
  tags or an unknown priority must be `Rejected` with usage, not a
  classification (Task 2 tests).
- With `claude-code` chosen and no token, the server must start, warn
  naming `CLAUDE_CODE_OAUTH_TOKEN`, and never spawn the CLI (Tasks 3
  and 4).

---

### Task 1: Move `ClaudeModel` and `Effort` to `classifier-prompt`

**Files:**

- Move: `server/crates/adapters/claude-api/src/model.rs` →
  `server/crates/adapters/classifier-prompt/src/model.rs` (tests
  included, unchanged)
- Modify: `classifier-prompt/src/lib.rs` (`mod model; pub use
  model::{ClaudeModel, Effort};`), `claude-api/src/lib.rs`
  (`pub use classifier_prompt::{ClaudeModel, Effort};`, drop
  `mod model`), `claude-api/src/{config,request,pricing}.rs` imports,
  both crates' `README.md`

**Interfaces:**

- Produces: `classifier_prompt::{ClaudeModel, Effort}` with the same
  API (`ALL`, `DEFAULT`, `as_str`, `from_str_exact`, and
  `ClaudeModel::has_fallback`, documented as "used by the API adapter
  only"). `claude_api::{ClaudeModel, Effort}` still resolve.

- [ ] **Step 1:** `git mv` the file, update the module declarations,
  re-export and imports. No behavior change: the existing tests are
  the proof.
- [ ] **Step 2:** `cargo test -p classifier-prompt -p claude-api -p app`
  → PASS (the two `model.rs` tests now run under `classifier-prompt`).
- [ ] **Step 3:** READMEs: `classifier-prompt` lists the two types;
  `claude-api` says they are re-exported from it.
- [ ] **Step 4:** `mise run ci:server` → green.
- [ ] **Step 5:** Commit `refactor(claude): share the model and effort lists between adapters`.

### Task 2: `claude-code` crate: config, stream reader, mapping

**Files:**

- Modify: `server/Cargo.toml` (`[workspace.dependencies]`:
  `claude-code = { path = "crates/adapters/claude-code" }`)
- Create: `server/crates/adapters/claude-code/Cargo.toml`, `README.md`,
  `src/lib.rs`, `src/config.rs`, `src/stream.rs`, `src/mapping.rs`,
  `tests/fixtures/*.jsonl`

**Interfaces:**

- Consumes: Task 1; `classifier_prompt::{parse_answer, MaxBodyChars}`;
  `domain::{Classification, NoAnswer, Tag}`;
  `ports::{ClassifierOutcome, ClassifierError, Usage, Billing, Secret}`.
- Produces:
  - `pub struct ClaudeCodeConfig { pub token: Option<Secret>, pub
    program: PathBuf, pub model: ClaudeModel, pub effort: Effort, pub
    max_body_chars: MaxBodyChars, pub home: PathBuf, pub search_path:
    Option<String>, pub timeout: Duration }`, `#[derive(Clone,
    Debug)]`. `search_path` is the `PATH` given to the CLI, read by
    `app` (no crate but `app` reads the environment).
  - `pub const DEFAULT_PROGRAM: &str = "claude";`
    `pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(120);`
  - `pub(crate) struct Run` with `Run::default()` and
    `pub(crate) fn push(&mut self, line: &str) -> Step`;
    `pub(crate) enum Step { Continue, Stop }` (`Stop` only for the
    bad `init`).
  - `pub(crate) fn outcome(run: Run, tags: &[Tag]) ->
    Result<ClassifierOutcome, ClassifierError>`.

Cargo dependencies of this task: `chrono`, `classifier-prompt`,
`domain`, `ports`, `serde`, `serde_json`, `tracing` (Task 3 adds the
process ones).

`Run` keeps, per the spec's "Reading the stream" table: whether an
`init` was seen and its `apiKeySource` (absent counts as not `none`);
`limit_rejected: bool` and `retry_at: Option<DateTime<Utc>>` from a
`rate_limit_event` whose `status` is `rejected` (`resetsAt` as Unix
seconds through `DateTime::from_timestamp`, invalid → `None`); the last
assistant `error` string; the `result` line's `subtype`, `is_error`,
`stop_reason`, `structured_output: Option<serde_json::Value>`,
`api_error_status: Option<u16>`, `usage`, `modelUsage`. Unknown lines
and non-JSON lines are ignored. `allowed_warning` logs at `info` with
`rateLimitType` and `utilization` only.

`outcome` applies the spec's "Mapping to the port" table from the row
"`init` source not `none`" down (the rows above it belong to Task 3),
first match wins, with the spec's `detail` codes. `Usage`: input =
`input_tokens + cache_creation_input_tokens + cache_read_input_tokens`
(saturating, missing fields 0), `output_tokens`, `served_model` = the
`modelUsage` key with the largest `outputTokens` (ties: the first in
key order; empty → `None`), `billing: Billing::Subscription`,
`cost: None`. `structured_output` is serialized with
`serde_json::to_string` and passed to `parse_answer`, then
`Classification::from_answer(answer, tags)`.

Fixtures (invented, one JSON object per line). Shapes to use:

```text
{"type":"system","subtype":"init","apiKeySource":"none","model":"claude-haiku-5-5","tools":[]}
{"type":"rate_limit_event","rate_limit_info":{"status":"rejected","resetsAt":1796482800,"rateLimitType":"five_hour","utilization":1.0}}
{"type":"assistant","message":{"role":"assistant","content":[]},"error":"rate_limit"}
{"type":"result","subtype":"success","is_error":false,"stop_reason":"end_turn","structured_output":{"category":"newsletter","priority":"low","needs_reply":false,"is_phishing":false,"spam_confidence":120,"summary":"A weekly digest.","reason":"Regular newsletter."},"usage":{"input_tokens":50,"cache_creation_input_tokens":0,"cache_read_input_tokens":900,"output_tokens":40},"modelUsage":{"claude-haiku-5-5":{"outputTokens":40},"claude-sonnet-5-5":{"outputTokens":5}},"total_cost_usd":0.0012}
```

`1796482800` is `2026-12-05T15:00:00Z`.

- [ ] **Step 1: Write the failing tests** in `src/mapping.rs` (each
  reads a fixture with `include_str!`, pushes every line into a `Run`,
  calls `outcome` with tags `newsletter` and `spam`):
  - `classification`: `Classified`, category `newsletter`,
    `spam_confidence` 100 (clamped from 120), usage input 950, output
    40, served model `claude-haiku-5-5`, `Billing::Subscription`,
    `cost` `None` (despite `total_cost_usd`);
  - `refusal` → `NoAnswer { kind: Refused }` with usage;
    `max_tokens` → `Truncated` with usage;
  - `structured_retries_exhausted` (`error_max_structured_output_retries`)
    and `max_turns` (`error_max_turns`) → `Rejected { usage: Some }`;
  - `success_without_structured_output`, `category_outside_tags`,
    `extra_field`, `unknown_priority` → `Rejected { usage: Some }`;
  - `limit_rejected_with_reset` → `Unavailable { detail:
    "claude_code_usage_limit", retry_at: Some(2026-12-05T15:00:00Z) }`,
    even though the fixture also ends with an error `result`;
    `limit_rejected_without_reset` → `retry_at: None`;
    `assistant_rate_limit_without_event` → same detail, `None`;
  - `warning_then_classification` (`allowed_warning`) → `Classified`;
  - `invalid_request` → `Rejected { usage: None }`;
    `authentication_failed` → `Unavailable("claude_code_authentication_failed")`;
  - `api_error_400`, `_413`, `_422` → `Rejected { usage: None }`;
    `api_error_529` → `Unavailable("claude_code_api_529")`;
    `api_error_without_status` → `Unavailable("claude_code_api_error")`;
  - `error_during_execution` → `Failed("claude_code_execution")`;
    `unknown_error_subtype` (`error_something`) →
    `Failed("claude_code_error_something")`;
  - `no_result` (only `init`) → `Unavailable("claude_code_no_result")`;
  - `api_key_source` (`"apiKeySource":"ANTHROPIC_API_KEY"`): `push`
    returns `Step::Stop` on that line, and `outcome` gives
    `Unavailable("claude_code_api_key_source")`; an `init` without
    `apiKeySource` also stops;
  - `noise_ignored`: a non-JSON line and `{"type":"user"}` before a
    classification do not change it;
  - `served_model_absent`: no `modelUsage` → `served_model` `None`;
    `usage_absent` → zero tokens, still `Classified`.
  - In `src/config.rs`: `debug_hides_token` (`format!("{config:?}")`
    does not contain `test-token-not-real`).
- [ ] **Step 2:** `cargo test -p claude-code` → FAIL (types missing).
- [ ] **Step 3:** Implement `config.rs`, `stream.rs`, `mapping.rs` as
  described above. Private serde structs for the lines; unknown fields
  allowed on envelopes (only the answer is strict).
- [ ] **Step 4:** `cargo test -p claude-code` → PASS.
- [ ] **Step 5:** `mise run ci:server` → green.
- [ ] **Step 6:** Commit `feat(claude): read the Claude Code CLI stream`.

### Task 3: `claude-code`: process and `ClaudeCodeClassifier`

**Files:**

- Create: `server/crates/adapters/claude-code/src/process.rs`,
  `src/classifier.rs`, `tests/cli.rs`, `tests/fake-claude` (mode
  `0755`, committed executable: `git add --chmod=+x`)
- Modify: `src/lib.rs`, `README.md`

**Interfaces:**

- Consumes: Task 2 (`Run`, `Step`, `outcome`, `ClaudeCodeConfig`);
  `classifier_prompt::{render, system_prompt, output_schema}`.
  Cargo: add `async-trait` and `tokio = { workspace = true, features =
  ["process", "io-util", "time", "rt"] }`; dev `tempfile`, `tokio`
  (`macros`, `rt-multi-thread`), `application` (`testing`).
- Produces: `pub struct ClaudeCodeClassifier`,
  `pub fn new(config: ClaudeCodeConfig) -> Self`, `impl Classifier`;
  manual `Debug` showing model and effort only. (No clock: nothing in
  this adapter reads the time; the spec's `clock` argument is dropped.)

`classify`, in order: no token → `Unavailable("claude_code_token_missing")`;
empty tags → `Failed("classifier_no_tags")`; build the command; spawn
(error → `Unavailable("claude_code_spawn")`); stdin and stdout piped,
stderr `Stdio::null()`; write `render(…)` to stdin from a spawned task
(`tokio::spawn`) that closes stdin after the write and whose error is
ignored (a killed child gives `EPIPE`); read stdout meanwhile, each
line to `Run::push`, `Step::Stop` ending the read. Never wait for the
writer before the child is killed or has exited: a child that stops
reading stdin would otherwise block the call until the timeout. Abort
the writer task when the call ends; the whole run is inside
`tokio::time::timeout(config.timeout, …)` (elapsed →
`child.kill().await`, `Unavailable("claude_code_timeout")`). After a
`Stop`, `child.kill().await` before mapping. Then `outcome(run, tags)`.
The exit status is waited for but does not change the mapping.

Command (`tokio::process::Command::new(&config.program)`):
`.env_clear()`, envs `PATH` (`config.search_path`, when `Some`; a
bare `program` is then looked up in it), `HOME` = `config.home`, `CLAUDE_CODE_OAUTH_TOKEN`,
`DISABLE_AUTOUPDATER=1`, `CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC=1`;
`.current_dir(&config.home)`; `.kill_on_drop(true)`; arguments in this
order:

```text
-p --output-format stream-json --verbose --input-format text
--model <model> --effort <effort>
--system-prompt <system_prompt(tags, language)>
--json-schema <output_schema(tags), compact>
--tools "" --setting-sources "" --strict-mcp-config
--disable-slash-commands --no-session-persistence --max-turns 4
```

`tests/fake-claude` (`#!/bin/sh`), in this order: `echo $$ >
"$HOME/pid"` (first, so a test can check the process even when the
adapter kills it early); writes `printf '%s\0' "$@"` to `$HOME/args`,
`env` to `$HOME/env`, stdin to `$HOME/stdin` (`cat >`), touches
`$HOME/ran`; `cat "$HOME/stream.jsonl"` if it exists; if `$HOME/sleep`
exists, `exec sleep 30` (same PID); exits with the code in
`$HOME/exit` (default 0). Each test makes a
`tempfile::tempdir()` as `home`, writes the files it needs, and sets
`program` to `concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fake-claude")`
and `search_path` to the test process's `PATH` (tests may read it).
A committed script avoids "text file busy" errors from writing an
executable while tests fork.

- [ ] **Step 1: Write the failing tests** in `tests/cli.rs`
  (`#[tokio::test]`, invented request with a body containing
  `UNIQUE-BODY-MARKER`):
  - `arguments_and_stdin`: with the classification fixture →
    `Classified`; `args` split with `split_terminator('\0')` equal the list above (model
    `claude-haiku-5-5`, effort `low`; system prompt and schema
    compared to `system_prompt`/`output_schema`); no argument contains
    `UNIQUE-BODY-MARKER`; `stdin` equals `render(&mail, max)`.
  - `environment_is_cleared`: the variable names in `env` are a
    subset of `PATH, HOME, CLAUDE_CODE_OAUTH_TOKEN,
    DISABLE_AUTOUPDATER, CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC,
    PWD, SHLVL, _, OLDPWD`; `CLAUDE_CODE_OAUTH_TOKEN` equals the test
    token; `HOME` equals the temp dir; no `ANTHROPIC_API_KEY`.
  - `nonzero_exit_with_result`: `exit` 1 after the classification
    fixture → `Classified`; `nonzero_exit_without_result`: empty
    stream, exit 1 → `Unavailable("claude_code_no_result")`.
  - `timeout_kills_the_child`: `sleep` present, `timeout` 300 ms →
    `Unavailable("claude_code_timeout")` within 5 s; afterwards
    `kill -0 <pid>` (via `std::process::Command::new("kill")`) fails.
  - `api_key_source_stops_the_run`: stream is the bad `init` line,
    `sleep` present, `timeout` 30 s → answered in under 5 s with
    `Unavailable("claude_code_api_key_source")`; the PID is gone.
  - `missing_program`: `program` = `<tmp>/nope` →
    `Unavailable("claude_code_spawn")`.
  - `no_token_spawns_nothing`: `token: None` →
    `Unavailable("claude_code_token_missing")`, no `ran` file.
  - `empty_tags_spawn_nothing`: → `Failed("classifier_no_tags")`, no
    `ran` file.
  - `classifier_debug_hides_token`: `format!("{classifier:?}")` lacks
    the token.
- [ ] **Step 2:** `cargo test -p claude-code --test cli` → FAIL.
- [ ] **Step 3:** Implement `process.rs` (command, run, timeout, kill)
  and `classifier.rs` as described above.
- [ ] **Step 4:** `cargo test -p claude-code` → PASS, run it three
  times to catch timing flakiness.
- [ ] **Step 5:** README of the crate: what the CLI is allowed to do
  (no tools, settings, MCP, commands, session), the environment it
  gets, the stdin rule, the configuration fields and defaults.
- [ ] **Step 6:** `mise run ci:server` → green.
- [ ] **Step 7:** Commit `feat(claude): classify through the Claude Code CLI`.

### Task 4: `app`: configuration, wiring, documentation

**Files:**

- Modify: `server/crates/app/Cargo.toml` (`claude-code`),
  `server/crates/app/src/config.rs`, `server/crates/app/src/main.rs`
  (wiring at `:82-94`, `prepare_dirs` at `:323`),
  `server/crates/app/tests/startup.rs`, `README.md` (configuration
  table at `:107-115`, new section "Classify on a Claude
  subscription"), `.env.example` (`:47-62`)

**Interfaces:**

- Consumes: Tasks 1–3.
- Produces: `ClassifierConfig::ClaudeCode(ClaudeCodeConfig)`;
  `KNOWN_VARIABLES: [&str; 20]` with `CLAUDE_CODE_OAUTH_TOKEN`,
  `CLAUDE_CODE_PATH` and `PATH`.

Parsing: `CLASSIFIER_BACKEND` accepts `anthropic-api` (default) and
`claude-code`; other values fail with "a classifier backend
(anthropic-api, claude-code)". The model, effort, body limit and
`ANTHROPIC_API_KEY` are parsed for both backends as today (an invalid
key is an error with either). `CLAUDE_CODE_OAUTH_TOKEN`: read with
`get` (blank → `None`), visible ASCII `0x21..=0x7E` else the fixed
error "is not a valid token (visible ASCII characters only)", wrapped
in `Secret`, parsed with either backend. `CLAUDE_CODE_PATH`: default
`claude`, any non-blank value as a `PathBuf`. `home` =
`data_dir.join("claude-code")`, `search_path` = the `PATH` variable
of the map (`get`, so blank → `None`), `timeout` =
`claude_code::DEFAULT_TIMEOUT`. `PATH` is not documented as a setting:
the README section says the CLI gets the server's `PATH`.

`main.rs`: `match &config.classifier`; for `ClaudeCode`, warn
"CLAUDE_CODE_OAUTH_TOKEN is not set: the classifier is unavailable"
when the token is `None`, and build `ClaudeCodeClassifier::new`.
`prepare_dirs` creates `home` with mode `0700` (recursive builder, as
`DATA_DIR`) when the backend is `ClaudeCode`.

- [ ] **Step 1: Write the failing tests** (`config.rs`):
  - change `classifier_lists`: the `CLASSIFIER_BACKEND` case uses
    `claude-cli` and expects `claude-code` in the allowed list;
  - `defaults` and the `classifier` helper: `match` with a panic on
    the other variant;
  - `claude_code_backend_parsed`: `CLASSIFIER_BACKEND=claude-code`,
    `CLAUDE_MODEL=claude-sonnet-5-5`, `CLAUDE_CODE_OAUTH_TOKEN="
    test-token-not-real "` → `ClaudeCode` with that model, token
    exposed `test-token-not-real`, `program` `claude`, `home`
    `<DATA_DIR>/claude-code`, timeout 120 s; with
    `CLAUDE_CODE_PATH=/opt/claude/bin/claude` → that path;
    `PATH=/usr/local/bin:/usr/bin` → `search_path` equal; unset →
    `None`;
  - `blank_token_is_none`;
  - `token_with_invalid_characters_is_rejected_without_quoting_it`
    (same inputs as the API key test);
  - `token_never_in_errors_or_debug`;
  - in `main.rs` tests: `prepare_dirs_creates_claude_code_home` (mode
    `0700`).
- [ ] **Step 2:** `cargo test -p app` → FAIL.
- [ ] **Step 3:** Implement parsing, wiring and `prepare_dirs`.
- [ ] **Step 4:** `startup.rs`: `serves_with_claude_code_without_a_token_and_warns`
  (as `serves_without_an_anthropic_key_and_warns`, with
  `CLASSIFIER_BACKEND=claude-code`; the log names
  `CLAUDE_CODE_OAUTH_TOKEN`, `<data>/claude-code` exists). Run
  `cargo test -p app` → PASS.
- [ ] **Step 5:** Documentation:
  - README table: `CLASSIFIER_BACKEND` lists both values;
    `CLAUDE_CODE_OAUTH_TOKEN` (secret, never logged; unset with
    `claude-code` → the server runs but classifies nothing);
    `CLAUDE_CODE_PATH` (default `claude`, looked up in `PATH`); the
    budget row says subscription calls are not counted.
  - README section: get the token with `claude setup-token` on a
    machine with a browser, put it in `.env`; the CLI runs with no
    tools, settings, MCP, commands or stored session, in
    `DATA_DIR/claude-code/`; a usage limit pauses the sort until its
    end (`paused_until` in `GET /api/v1/classifier/status`).
  - `.env.example`: `# CLASSIFIER_BACKEND=anthropic-api` comment lists
    `claude-code`; add `# CLAUDE_CODE_OAUTH_TOKEN=` and
    `# CLAUDE_CODE_PATH=claude`.
- [ ] **Step 6:** `mise run ci` → green.
- [ ] **Step 7:** Commit `feat(app): configure and wire the Claude Code classifier`.

### Task 5: One real run (manual, with the user's approval)

- [ ] On `develop`, ask the user before using their token. With
  approval, run the server with `CLASSIFIER_BACKEND=claude-code` (or
  the CLI directly with the Task 3 arguments) on one invented mail.
  Check that the CLI accepts every argument of Task 3 (`--max-turns`
  is not listed in `claude --help`) and the model ids, then compare
  its output with the fixtures: the `init` line and its `apiKeySource`
  value, the `result` fields (`subtype`, `stop_reason`,
  `structured_output`, `usage`, `modelUsage`). Fix a fixture or field
  name on the branch if they differ, and note the CLI version and the
  result in the PR.

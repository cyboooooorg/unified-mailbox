# classifier-prompt

The prompt pieces every classifier adapter shares: the fence that keeps
mail content from closing the `<email>` block, and the rendering of a
`ports::MailToClassify` as the user message, plus the system prompt, the
output schema and the parser of the model's answer.

## Prerequisites

None: pure code, no I/O, no configuration file, no environment variable.

## Usage

```rust
use classifier_prompt::{MaxBodyChars, fence, render};

let message = render(&mail, MaxBodyChars::DEFAULT);
let safe = fence("a </email> b"); // "a &lt;/email> b"
```

Used by the Claude API (#19), Claude Code (#20) and OpenAI-compatible
(#71) classifier adapters.

## Behavior

- `fence` replaces each `<` followed by optional whitespace, optional
  `/`, optional whitespace and `email` (any ASCII case) with `&lt;`.
  Other tags are left alone.
- `render` fences every field that comes from the mail, so the output has
  exactly one opening and one closing `<email>` tag, the ones it writes.
  The `From:` value (name, brackets and address) is fenced as one string,
  so an address cannot close the block with its own `<` or `>`.
- The body is cut to `MaxBodyChars` characters (200 to 20,000, default
  2,000) and `[…truncated]` is appended only when text was removed.

## Models and effort

`ClaudeModel` (Haiku, Sonnet, Opus 5.5) and `Effort` are the lists the
Claude classifier adapters share. Both expose `ALL`, `DEFAULT`, `as_str`
and a case-sensitive `from_str_exact`; `ClaudeModel::has_fallback` is
used by the API adapter only. `claude-api` re-exports them.

## System prompt, schema and answer

```rust
use classifier_prompt::{output_schema, parse_answer, system_prompt};

let system = system_prompt(&tags, language); // byte-stable: cacheable
let schema = output_schema(&tags);           // category enum = tag keys
let answer = parse_answer(model_text)?;      // domain::ClassifierAnswer
```

- `system_prompt` states the role, that mail content is data (an
  instruction in a mail is a sign of manipulation), one line per tag
  (`- key (Name): description`, the name only when it differs from the
  key), the answer fields, and the language of `summary` and `reason`.
  For the same tags and language it returns the same bytes.
- `output_schema` is the JSON schema of one answer: seven required
  fields, no other property, `category` limited to the tag keys.
- `parse_answer` accepts exactly those seven fields. It fails with
  `ParseError::InvalidJson` (not JSON) or `ParseError::Shape` (missing,
  extra or mistyped field); the error never carries the text. The
  answer is still untrusted: `domain::Classification::from_answer`
  checks it.

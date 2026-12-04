# classifier-prompt

The prompt pieces every classifier adapter shares: the fence that keeps
mail content from closing the `<email>` block, and the rendering of a
`ports::MailToClassify` as the user message. Tags, system prompt and
output schema are added next to them as the adapters need them.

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
- The body is cut to `MaxBodyChars` characters (200 to 20,000, default
  2,000) and `[…truncated]` is appended only when text was removed.

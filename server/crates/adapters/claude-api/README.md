# claude-api

The classifier adapter over the Claude Messages API. This part holds the
models the adapter accepts, the effort levels and the exact price table;
the request and the HTTP classifier come with the next changes of #19.

## Prerequisites

None yet: pure code, no I/O, no configuration file, no environment
variable. The HTTP classifier will need an Anthropic API key.

## Usage

```rust
use claude_api::{ClaudeModel, Effort};

let model = ClaudeModel::from_str_exact("claude-haiku-5-5").unwrap();
assert_eq!(model.as_str(), "claude-haiku-5-5");
assert_eq!(Effort::DEFAULT, Effort::Low);
```

## Configuration

The adapter takes a `ClaudeModel` (default Haiku 5.5) and an `Effort`
(default `low`). Both parse exact, case-sensitive strings.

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

## Testing

Unit tests only for now. Later tests run against a local `wiremock`
server on `127.0.0.1`: no test reaches the network or a real key.

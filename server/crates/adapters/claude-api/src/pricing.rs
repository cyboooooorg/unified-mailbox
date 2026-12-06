//! Exact cost of a call, in nano-dollars, from the usage the API reports.

use classifier_prompt::ClaudeModel;
use ports::Cost;
use serde::Deserialize;

/// The `usage` object of a Messages API response.
#[derive(Clone, Debug, Deserialize)]
pub(crate) struct ApiUsage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    #[serde(default)]
    pub cache_creation_input_tokens: u64,
    #[serde(default)]
    pub cache_read_input_tokens: u64,
}

/// Nano-dollars per token.
struct Rates {
    input: u64,
    output: u64,
    cache_write: u64,
    cache_read: u64,
}

const HAIKU: Rates = Rates {
    input: 100,
    output: 500,
    cache_write: 125,
    cache_read: 10,
};
const HAIKU_LONG_PROMPT: Rates = Rates {
    input: 500,
    output: 2_500,
    cache_write: 625,
    cache_read: 50,
};
const SONNET: Rates = Rates {
    input: 2_000,
    output: 10_000,
    cache_write: 2_500,
    cache_read: 100,
};
const OPUS: Rates = Rates {
    input: 4_000,
    output: 20_000,
    cache_write: 5_000,
    cache_read: 200,
};

/// Haiku prompts above this many tokens use the long-prompt rates.
const HAIKU_LONG_PROMPT_THRESHOLD: u64 = 100_000;

/// A served model matches a model id when equal or a dated snapshot of it
/// (`{id}-…`).
fn is_model(served: &str, model: ClaudeModel) -> bool {
    let id = model.as_str();
    served == id
        || served
            .strip_prefix(id)
            .is_some_and(|rest| rest.starts_with('-'))
}

/// The cost of a call, from the model the API reports having served.
/// An unknown model is priced at the highest rates, so a bill is never
/// underestimated.
pub(crate) fn price(served_model: &str, usage: &ApiUsage) -> Cost {
    let prompt = usage
        .input_tokens
        .saturating_add(usage.cache_creation_input_tokens)
        .saturating_add(usage.cache_read_input_tokens);
    let rates = if is_model(served_model, ClaudeModel::Haiku55) {
        if prompt > HAIKU_LONG_PROMPT_THRESHOLD {
            HAIKU_LONG_PROMPT
        } else {
            HAIKU
        }
    } else if is_model(served_model, ClaudeModel::Sonnet55) {
        SONNET
    } else if is_model(served_model, ClaudeModel::Opus55) {
        OPUS
    } else {
        tracing::warn!(
            served_model,
            "no price for the served model; priced at the highest rates"
        );
        OPUS
    };
    // Saturating: absurd usage numbers must not panic the worker.
    Cost::from_nanodollars(
        usage
            .input_tokens
            .saturating_mul(rates.input)
            .saturating_add(usage.output_tokens.saturating_mul(rates.output))
            .saturating_add(
                usage
                    .cache_creation_input_tokens
                    .saturating_mul(rates.cache_write),
            )
            .saturating_add(
                usage
                    .cache_read_input_tokens
                    .saturating_mul(rates.cache_read),
            ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn usage(input: u64, output: u64, write: u64, read: u64) -> ApiUsage {
        ApiUsage {
            input_tokens: input,
            output_tokens: output,
            cache_creation_input_tokens: write,
            cache_read_input_tokens: read,
        }
    }

    fn nano(model: &str, u: ApiUsage) -> u64 {
        price(model, &u).nanodollars()
    }

    #[test]
    fn huge_usage_saturates() {
        let huge = u64::MAX;
        assert_eq!(
            nano("claude-haiku-5-5", usage(huge, huge, huge, huge)),
            u64::MAX
        );
    }

    #[test]
    fn haiku_without_cache() {
        assert_eq!(nano("claude-haiku-5-5", usage(1_000, 200, 0, 0)), 200_000);
    }

    #[test]
    fn haiku_with_cache() {
        assert_eq!(
            nano("claude-haiku-5-5", usage(300, 100, 600, 1_000)),
            165_000
        );
    }

    #[test]
    fn haiku_threshold() {
        assert_eq!(
            nano("claude-haiku-5-5", usage(100_000, 0, 0, 0)),
            10_000_000
        );
        assert_eq!(
            nano("claude-haiku-5-5", usage(100_001, 0, 0, 0)),
            50_000_500
        );
    }

    #[test]
    fn haiku_threshold_counts_cache_tokens() {
        // 50,000 + 30,000 + 20,001 = 100,001 prompt tokens: upper tier.
        assert_eq!(
            nano("claude-haiku-5-5", usage(50_000, 0, 30_000, 20_001)),
            50_000 * 500 + 30_000 * 625 + 20_001 * 50
        );
    }

    #[test]
    fn opus_and_sonnet() {
        assert_eq!(nano("claude-opus-5-5", usage(1_000, 100, 0, 0)), 6_000_000);
        assert_eq!(
            nano("claude-sonnet-5-5", usage(1_000, 100, 0, 0)),
            3_000_000
        );
    }

    #[test]
    fn sonnet_and_opus_cache_rates() {
        assert_eq!(
            nano("claude-sonnet-5-5", usage(0, 0, 10, 10)),
            10 * 2_500 + 10 * 100
        );
        assert_eq!(
            nano("claude-opus-5-5", usage(0, 0, 10, 10)),
            10 * 5_000 + 10 * 200
        );
    }

    #[test]
    fn unknown_model_priced_at_highest() {
        assert_eq!(nano("claude-opus-4-8", usage(1_000, 100, 0, 0)), 6_000_000);
    }

    #[test]
    fn dated_snapshot_matches() {
        assert_eq!(
            nano("claude-haiku-5-5-20261001", usage(1_000, 200, 0, 0)),
            200_000
        );
        assert_eq!(
            nano("claude-haiku-5-55", usage(1_000, 100, 0, 0)),
            6_000_000
        );
    }
}

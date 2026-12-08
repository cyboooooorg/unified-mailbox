//! The models and effort levels the Claude classifier adapters accept.

/// A Claude model the classifier can call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClaudeModel {
    Haiku55,
    Sonnet55,
    Opus55,
}

impl ClaudeModel {
    pub const ALL: [Self; 3] = [Self::Haiku55, Self::Sonnet55, Self::Opus55];
    pub const DEFAULT: Self = Self::Haiku55;

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Haiku55 => "claude-haiku-5-5",
            Self::Sonnet55 => "claude-sonnet-5-5",
            Self::Opus55 => "claude-opus-5-5",
        }
    }

    /// Case-sensitive: configuration must spell the model id exactly.
    pub fn from_str_exact(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|m| m.as_str() == s)
    }

    /// Whether a stronger model exists to retry with: false for Haiku, the
    /// default and cheapest model, which is the last resort itself.
    ///
    /// Used by the API adapter only.
    pub fn has_fallback(self) -> bool {
        self != Self::Haiku55
    }
}

/// How much reasoning effort the request asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Effort {
    Low,
    Medium,
    High,
}

impl Effort {
    pub const ALL: [Self; 3] = [Self::Low, Self::Medium, Self::High];
    pub const DEFAULT: Self = Self::Low;

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
        }
    }

    pub fn from_str_exact(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|e| e.as_str() == s)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_and_effort_round_trip() {
        for m in ClaudeModel::ALL {
            assert_eq!(ClaudeModel::from_str_exact(m.as_str()), Some(m));
        }
        for e in Effort::ALL {
            assert_eq!(Effort::from_str_exact(e.as_str()), Some(e));
        }
        assert_eq!(ClaudeModel::Haiku55.as_str(), "claude-haiku-5-5");
        assert_eq!(ClaudeModel::Sonnet55.as_str(), "claude-sonnet-5-5");
        assert_eq!(ClaudeModel::Opus55.as_str(), "claude-opus-5-5");
        assert_eq!(ClaudeModel::from_str_exact("Claude-Haiku-5-5"), None);
        assert_eq!(Effort::from_str_exact("Low"), None);
        assert_eq!(ClaudeModel::DEFAULT, ClaudeModel::Haiku55);
        assert_eq!(Effort::DEFAULT, Effort::Low);
    }

    #[test]
    fn only_haiku_has_no_fallback() {
        assert!(!ClaudeModel::Haiku55.has_fallback());
        assert!(ClaudeModel::Sonnet55.has_fallback());
        assert!(ClaudeModel::Opus55.has_fallback());
    }
}

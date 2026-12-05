//! The monthly budget of the classifier: costs, months and alert levels.

use chrono::{DateTime, Datelike, Utc};
use thiserror::Error;

/// An exact amount of money in nano-dollars, so per-token prices such as
/// 0.10 USD per million tokens stay integers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Default)]
pub struct Cost(u64);

impl Cost {
    pub fn from_nanodollars(nanodollars: u64) -> Self {
        Self(nanodollars)
    }

    pub fn nanodollars(self) -> u64 {
        self.0
    }

    /// The sum, capped at the largest cost instead of overflowing.
    pub fn saturating_add(self, other: Cost) -> Cost {
        Cost(self.0.saturating_add(other.0))
    }
}

/// A calendar month in UTC, the period a budget applies to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Month {
    year: i32,
    month: u32,
}

impl Month {
    /// The month an instant falls in.
    pub fn of(at: DateTime<Utc>) -> Month {
        Month {
            year: at.year(),
            month: at.month(),
        }
    }

    /// Stable code such as `2026-12`, used in storage and in the API.
    pub fn as_code(&self) -> String {
        format!("{:04}-{:02}", self.year, self.month)
    }

    /// Exact codes only: four digits, `-`, two digits, month 1 to 12.
    pub fn from_code(code: &str) -> Option<Month> {
        let b = code.as_bytes();
        if b.len() != 7 || b[4] != b'-' {
            return None;
        }
        if !b[..4].iter().chain(&b[5..]).all(u8::is_ascii_digit) {
            return None;
        }
        let year: i32 = code[..4].parse().ok()?;
        let month: u32 = code[5..].parse().ok()?;
        (1..=12).contains(&month).then_some(Month { year, month })
    }
}

/// How much the classifier may spend per month.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Budget {
    Unlimited,
    Monthly(Cost),
}

/// The budget in dollars is outside 0 to 1000.
#[derive(Clone, Debug, PartialEq, Eq, Error)]
#[error("budget_out_of_range")]
pub struct BudgetOutOfRange;

const NANODOLLARS_PER_DOLLAR: u64 = 1_000_000_000;
const MAX_DOLLARS: u32 = 1000;

impl Budget {
    /// Used until the user sets one.
    pub const DEFAULT: Budget = Budget::Unlimited;

    /// 0 means unlimited; 1 to 1000 is a monthly limit in dollars.
    pub fn from_dollars(dollars: u32) -> Result<Budget, BudgetOutOfRange> {
        match dollars {
            0 => Ok(Budget::Unlimited),
            1..=MAX_DOLLARS => Ok(Budget::Monthly(Cost::from_nanodollars(
                u64::from(dollars) * NANODOLLARS_PER_DOLLAR,
            ))),
            _ => Err(BudgetOutOfRange),
        }
    }

    /// The monthly limit, none when unlimited.
    pub fn limit(&self) -> Option<Cost> {
        match self {
            Budget::Unlimited => None,
            Budget::Monthly(limit) => Some(*limit),
        }
    }

    /// Where `spent` stands: a warning from 80 % of the limit, reached
    /// from 100 %.
    pub fn level(&self, spent: Cost) -> BudgetLevel {
        let Some(limit) = self.limit() else {
            return BudgetLevel::Under;
        };
        let (spent, limit) = (
            u128::from(spent.nanodollars()),
            u128::from(limit.nanodollars()),
        );
        if spent >= limit {
            BudgetLevel::Reached
        } else if spent * 5 >= limit * 4 {
            BudgetLevel::Warning
        } else {
            BudgetLevel::Under
        }
    }
}

/// Where the spending stands against the budget.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BudgetLevel {
    Under,
    Warning,
    Reached,
}

impl BudgetLevel {
    /// The alerts this level has crossed, in the order they fire.
    pub fn alerts(self) -> &'static [BudgetAlert] {
        match self {
            Self::Under => &[],
            Self::Warning => &[BudgetAlert::Warning],
            Self::Reached => &[BudgetAlert::Warning, BudgetAlert::Reached],
        }
    }
}

/// A threshold crossed once per month, marked and published.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BudgetAlert {
    Warning,
    Reached,
}

impl BudgetAlert {
    /// Stable code, used in storage and in the API.
    pub fn as_code(self) -> &'static str {
        match self {
            Self::Warning => "warning",
            Self::Reached => "reached",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cost(n: u64) -> Cost {
        Cost::from_nanodollars(n)
    }

    #[test]
    fn budget_from_dollars() {
        assert_eq!(Budget::from_dollars(0), Ok(Budget::Unlimited));
        assert_eq!(
            Budget::from_dollars(1),
            Ok(Budget::Monthly(cost(1_000_000_000)))
        );
        assert_eq!(
            Budget::from_dollars(1000),
            Ok(Budget::Monthly(cost(1_000_000_000_000)))
        );
        assert_eq!(Budget::from_dollars(1001), Err(BudgetOutOfRange));
        assert_eq!(Budget::DEFAULT, Budget::Unlimited);
    }

    #[test]
    fn levels_at_exact_thresholds() {
        let b = Budget::from_dollars(1).unwrap();
        assert_eq!(b.level(cost(799_999_999)), BudgetLevel::Under);
        assert_eq!(b.level(cost(800_000_000)), BudgetLevel::Warning);
        assert_eq!(b.level(cost(999_999_999)), BudgetLevel::Warning);
        assert_eq!(b.level(cost(1_000_000_000)), BudgetLevel::Reached);
        assert_eq!(b.level(cost(5_000_000_000)), BudgetLevel::Reached);
        assert_eq!(Budget::Unlimited.level(cost(u64::MAX)), BudgetLevel::Under);
        let big = Budget::from_dollars(1000).unwrap();
        assert_eq!(big.level(cost(800_000_000_000)), BudgetLevel::Warning);
        assert_eq!(big.level(cost(u64::MAX)), BudgetLevel::Reached);
    }

    #[test]
    fn alerts() {
        assert_eq!(BudgetLevel::Under.alerts(), &[]);
        assert_eq!(BudgetLevel::Warning.alerts(), &[BudgetAlert::Warning]);
        assert_eq!(
            BudgetLevel::Reached.alerts(),
            &[BudgetAlert::Warning, BudgetAlert::Reached]
        );
    }

    #[test]
    fn month_boundary() {
        let end: DateTime<Utc> = "2026-12-31T23:59:59.999Z".parse().unwrap();
        let start: DateTime<Utc> = "2027-01-01T00:00:00Z".parse().unwrap();
        assert_eq!(Month::of(end).as_code(), "2026-12");
        assert_eq!(Month::of(start).as_code(), "2027-01");
    }

    #[test]
    fn month_codes() {
        let m = Month::from_code("2026-03").unwrap();
        assert_eq!(m.as_code(), "2026-03");
        for bad in [
            "2026-13", "2026-00", "2026-3", "26-03", "2026-03 ", "+026-03", "2026_03",
        ] {
            assert_eq!(Month::from_code(bad), None, "{bad}");
        }
    }

    #[test]
    fn cost_saturating_add() {
        assert_eq!(cost(u64::MAX - 1).saturating_add(cost(5)), cost(u64::MAX));
        assert_eq!(cost(2).saturating_add(cost(3)), cost(5));
    }

    #[test]
    fn alert_codes() {
        assert_eq!(BudgetAlert::Warning.as_code(), "warning");
        assert_eq!(BudgetAlert::Reached.as_code(), "reached");
    }
}

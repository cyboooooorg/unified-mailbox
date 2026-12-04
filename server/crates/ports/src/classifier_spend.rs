//! Storage of what the classifier has cost, month by month.

use chrono::{DateTime, Utc};
use domain::{BudgetAlert, Cost, Month};

use crate::devices::RepositoryError;

/// What a month has cost and which alerts it already raised.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MonthSpend {
    pub spent: Cost,
    pub warned_at: Option<DateTime<Utc>>,
    pub reached_at: Option<DateTime<Utc>>,
}

/// The classifier's spend, one row per UTC month.
#[async_trait::async_trait]
pub trait ClassifierSpendRepository: Send + Sync {
    /// Zero and no marks when the month has no row; creates nothing.
    async fn spend(&self, month: Month) -> Result<MonthSpend, RepositoryError>;

    /// Adds atomically; returns the new total and marks.
    async fn add(
        &self,
        month: Month,
        cost: Cost,
        at: DateTime<Utc>,
    ) -> Result<MonthSpend, RepositoryError>;

    /// Sets `warned_at` or `reached_at` when unset; `true` when this call
    /// set it.
    async fn mark(
        &self,
        month: Month,
        alert: BudgetAlert,
        at: DateTime<Utc>,
    ) -> Result<bool, RepositoryError>;
}

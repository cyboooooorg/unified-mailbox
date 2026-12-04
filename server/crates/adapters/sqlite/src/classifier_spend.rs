//! `ClassifierSpendRepository` over SQLite: one row per month.

use chrono::{DateTime, Utc};
use domain::{BudgetAlert, Cost, Month};
use ports::{ClassifierSpendRepository, MonthSpend, RepositoryError};

use crate::store::Store;
use crate::time::{from_db, to_db};

fn fail(err: impl std::error::Error + Send + Sync + 'static) -> RepositoryError {
    RepositoryError(Box::new(err))
}

fn corrupt(what: &str) -> RepositoryError {
    RepositoryError(format!("stored {what} is invalid").into())
}

type Row = (i64, Option<String>, Option<String>);

fn month_spend((nanodollars, warned, reached): Row) -> Result<MonthSpend, RepositoryError> {
    let date = |text: Option<String>, what: &str| {
        text.map(|t| from_db(&t).ok_or_else(|| corrupt(what)))
            .transpose()
    };
    Ok(MonthSpend {
        spent: Cost::from_nanodollars(u64::try_from(nanodollars).map_err(|_| corrupt("spend"))?),
        warned_at: date(warned, "warning date")?,
        reached_at: date(reached, "reached date")?,
    })
}

#[async_trait::async_trait]
impl ClassifierSpendRepository for Store {
    async fn spend(&self, month: Month) -> Result<MonthSpend, RepositoryError> {
        let row: Option<Row> = sqlx::query_as(
            "SELECT nanodollars, warned_at, reached_at FROM classifier_spend WHERE month = ?",
        )
        .bind(month.as_code())
        .fetch_optional(self.read())
        .await
        .map_err(fail)?;
        row.map(month_spend)
            .transpose()
            .map(Option::unwrap_or_default)
    }

    async fn add(
        &self,
        month: Month,
        cost: Cost,
        at: DateTime<Utc>,
    ) -> Result<MonthSpend, RepositoryError> {
        let nanodollars = i64::try_from(cost.nanodollars())
            .map_err(|_| RepositoryError("classifier cost is out of range".into()))?;
        let row: Row = sqlx::query_as(
            "INSERT INTO classifier_spend (month, nanodollars, updated_at) VALUES (?, ?, ?) \
             ON CONFLICT (month) DO UPDATE SET \
             nanodollars = nanodollars + excluded.nanodollars, \
             updated_at = excluded.updated_at \
             RETURNING nanodollars, warned_at, reached_at",
        )
        .bind(month.as_code())
        .bind(nanodollars)
        .bind(to_db(at))
        .fetch_one(self.write())
        .await
        .map_err(fail)?;
        month_spend(row)
    }

    async fn mark(
        &self,
        month: Month,
        alert: BudgetAlert,
        at: DateTime<Utc>,
    ) -> Result<bool, RepositoryError> {
        let mut tx = self.write().begin().await.map_err(fail)?;
        sqlx::query(
            "INSERT INTO classifier_spend (month, updated_at) VALUES (?, ?) \
             ON CONFLICT (month) DO NOTHING",
        )
        .bind(month.as_code())
        .bind(to_db(at))
        .execute(&mut *tx)
        .await
        .map_err(fail)?;
        let update = match alert {
            BudgetAlert::Warning => sqlx::query(
                "UPDATE classifier_spend SET warned_at = ?, updated_at = ? \
                 WHERE month = ? AND warned_at IS NULL",
            ),
            BudgetAlert::Reached => sqlx::query(
                "UPDATE classifier_spend SET reached_at = ?, updated_at = ? \
                 WHERE month = ? AND reached_at IS NULL",
            ),
        };
        let set = update
            .bind(to_db(at))
            .bind(to_db(at))
            .bind(month.as_code())
            .execute(&mut *tx)
            .await
            .map_err(fail)?
            .rows_affected()
            == 1;
        tx.commit().await.map_err(fail)?;
        Ok(set)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use chrono::TimeZone;
    use tokio::task::JoinSet;

    use super::*;
    use crate::store::test_store;

    fn t0() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 4, 9, 0, 0).unwrap()
    }

    fn dec() -> Month {
        Month::of(t0())
    }

    fn jan() -> Month {
        Month::from_code("2027-01").unwrap()
    }

    fn cost(n: u64) -> Cost {
        Cost::from_nanodollars(n)
    }

    #[tokio::test]
    async fn spend_of_an_empty_month_is_zero_and_creates_no_row() {
        let (store, _dir) = test_store().await;
        assert_eq!(store.spend(dec()).await.unwrap(), MonthSpend::default());
        let rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM classifier_spend")
            .fetch_one(store.read())
            .await
            .unwrap();
        assert_eq!(rows, 0);
    }

    #[tokio::test]
    async fn add_creates_then_accumulates() {
        let (store, _dir) = test_store().await;
        assert_eq!(
            store.add(dec(), cost(300), t0()).await.unwrap().spent,
            cost(300)
        );
        assert_eq!(
            store.add(dec(), cost(700), t0()).await.unwrap().spent,
            cost(1000)
        );
        assert_eq!(store.spend(dec()).await.unwrap().spent, cost(1000));
        assert_eq!(store.spend(jan()).await.unwrap().spent, cost(0));
    }

    #[tokio::test]
    async fn concurrent_adds_are_all_counted() {
        let (store, _dir) = test_store().await;
        let store = Arc::new(store);
        let mut tasks = JoinSet::new();
        for _ in 0..20 {
            let store = store.clone();
            tasks.spawn(async move { store.add(dec(), cost(1_000), t0()).await.unwrap() });
        }
        while let Some(done) = tasks.join_next().await {
            done.unwrap();
        }
        assert_eq!(store.spend(dec()).await.unwrap().spent, cost(20_000));
    }

    #[tokio::test]
    async fn mark_sets_once() {
        let (store, _dir) = test_store().await;
        let later = t0() + chrono::Duration::minutes(5);
        assert!(store.mark(dec(), BudgetAlert::Warning, t0()).await.unwrap());
        assert!(
            !store
                .mark(dec(), BudgetAlert::Warning, later)
                .await
                .unwrap()
        );
        assert!(
            store
                .mark(dec(), BudgetAlert::Reached, later)
                .await
                .unwrap()
        );
        let spend = store.spend(dec()).await.unwrap();
        assert_eq!(spend.spent, cost(0));
        assert_eq!(spend.warned_at, Some(t0()));
        assert_eq!(spend.reached_at, Some(later));
    }

    #[tokio::test]
    async fn cost_above_i64_max_is_refused() {
        let (store, _dir) = test_store().await;
        store.add(dec(), cost(5), t0()).await.unwrap();
        assert!(store.add(dec(), cost(u64::MAX), t0()).await.is_err());
        assert_eq!(store.spend(dec()).await.unwrap().spent, cost(5));
    }

    #[tokio::test]
    async fn unreadable_stored_date_is_an_error() {
        let (store, _dir) = test_store().await;
        sqlx::query(
            "INSERT INTO classifier_spend (month, warned_at, updated_at) \
             VALUES ('2026-12', 'yesterday', 'x')",
        )
        .execute(store.write())
        .await
        .unwrap();
        assert!(store.spend(dec()).await.is_err());
    }
}

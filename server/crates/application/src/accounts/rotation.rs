use std::sync::Arc;

use async_trait::async_trait;
use domain::AccountId;
use ports::{AccountRepository, CredentialsSink, ProviderCredentials, RepositoryError};

/// Stores the credentials a provider rotated in the account's row, through
/// [`AccountRepository::rotate_credentials`]: a reconnection, a reconnect
/// mark or a removal that came first wins.
pub struct AccountCredentialsSink(pub Arc<dyn AccountRepository>);

#[async_trait]
impl CredentialsSink for AccountCredentialsSink {
    async fn store(
        &self,
        account: AccountId,
        previous: &ProviderCredentials,
        new: &ProviderCredentials,
    ) -> Result<bool, RepositoryError> {
        self.0.rotate_credentials(account, previous, new).await
    }
}

#[cfg(test)]
mod tests {
    use chrono::{TimeZone, Utc};
    use domain::{
        Actor, AuditAction, AuditEntry, EmailAddress, ProviderKind, Resource, SystemTask,
    };
    use ports::{Secret, Upserted};

    use super::*;
    use crate::testing::InMemoryAccounts;

    fn creds(raw: &str) -> ProviderCredentials {
        ProviderCredentials::new(Secret::new(raw.into()))
    }

    fn entry(action: AuditAction) -> AuditEntry {
        AuditEntry::new(
            Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap(),
            &Actor::system(SystemTask::Sync),
            Resource::Account,
            action,
        )
    }

    async fn connect(accounts: &InMemoryAccounts, address: &str) -> AccountId {
        let added = accounts
            .upsert_connected(
                ProviderKind::Outlook,
                &EmailAddress::parse(address).unwrap(),
                &creds("secret-1"),
                Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap(),
                entry(AuditAction::Added),
            )
            .await
            .unwrap();
        match added {
            Upserted::Added(id) => id,
            other => panic!("unexpected {other:?}"),
        }
    }

    async fn stored(accounts: &InMemoryAccounts, id: AccountId) -> Option<String> {
        let credentials = accounts.credentials(id).await.unwrap();
        credentials.map(|c| c.expose().to_owned())
    }

    #[tokio::test]
    async fn the_sink_replaces_only_the_previous_credentials() {
        let accounts = InMemoryAccounts::new();
        let id = connect(&accounts, "alice@example.com").await;
        let audited = accounts.audit().len();
        let sink = AccountCredentialsSink(accounts.clone());

        let (old, new) = (creds("secret-1"), creds("secret-2"));
        assert!(sink.store(id, &old, &new).await.unwrap());
        assert_eq!(stored(&accounts, id).await.as_deref(), Some("secret-2"));

        let late = creds("secret-3");
        assert!(!sink.store(id, &old, &late).await.unwrap());
        assert_eq!(stored(&accounts, id).await.as_deref(), Some("secret-2"));
        assert_eq!(accounts.audit().len(), audited);

        accounts.fail_next(RepositoryError("down".into()));
        assert!(sink.store(id, &new, &late).await.is_err());
    }

    #[tokio::test]
    async fn the_sink_leaves_marked_and_removing_accounts() {
        let accounts = InMemoryAccounts::new();
        let sink = AccountCredentialsSink(accounts.clone());
        let (old, new) = (creds("secret-1"), creds("secret-2"));

        let marked = connect(&accounts, "alice@example.com").await;
        let audit = entry(AuditAction::Disconnected);
        assert!(
            accounts
                .mark_for_reconnect(
                    marked,
                    &ports::Refused::Credentials(old.clone()),
                    "x",
                    audit
                )
                .await
                .unwrap()
        );
        assert!(!sink.store(marked, &old, &new).await.unwrap());
        assert_eq!(stored(&accounts, marked).await, None);

        let removing = connect(&accounts, "bob@example.com").await;
        accounts.begin_removal_now(removing);
        assert!(!sink.store(removing, &old, &new).await.unwrap());
        assert_eq!(
            stored(&accounts, removing).await.as_deref(),
            Some("secret-1")
        );
    }
}

use std::time::Duration;

use domain::{AuditAction, AuditEntry, ConnectOutcome, Event, ProviderKind, Resource};
use futures_util::future::{Either, select};
use ports::{
    MailProviderError, OAuthConnector, ProviderCredentials, RepositoryError, SCOPE_MISSING,
    Upserted,
};

use crate::Deps;

/// How long a best-effort revocation may take before it is abandoned.
pub const REVOKE_TIMEOUT: Duration = Duration::from_secs(10);

/// The query of the provider's callback. Not `Debug`: `state` and `code`
/// are never logged.
pub struct CallbackParams {
    pub state: Option<String>,
    pub code: Option<String>,
    pub error: Option<String>,
}

/// Completes an authorization from the provider's callback.
pub struct FinishConnect(Deps);

impl FinishConnect {
    pub fn new(deps: Deps) -> Self {
        FinishConnect(deps)
    }

    /// Every refusal is an outcome; only a storage error is `Err`.
    ///
    /// 1. The `state` must name a pending entry of this provider, else
    ///    `Expired`. The entry is consumed: a second callback is expired.
    /// 2. An `error` is `Denied` when the consent was refused
    ///    (`access_denied`, `consent_required`, `interaction_required`),
    ///    else `Failed`; no code either is `Failed`.
    /// 3. The code is exchanged once.
    /// 4. A reconnect whose account is gone is `Failed`, one granted for
    ///    another address `AccountMismatch`; nothing is written, and the
    ///    fresh grant is revoked only when no account has that address
    ///    (revoking ends the whole grant of that user to this client).
    /// 5. The account is written with the actor captured at start. The
    ///    previous credentials of a reconnected account are dropped, never
    ///    revoked: that would end the new grant too. An account being
    ///    removed is `AccountRemoving`, nothing written, nothing revoked.
    ///    When the write fails, the fresh grant is revoked best effort
    ///    unless an account has that address or the lookup fails too.
    pub async fn execute(
        &self,
        provider: ProviderKind,
        params: CallbackParams,
    ) -> Result<ConnectOutcome, RepositoryError> {
        let deps = &self.0;
        let pending = params
            .state
            .as_deref()
            .and_then(|state| deps.pending.take(deps.clock.now(), state))
            .filter(|pending| pending.provider == provider);
        let Some(pending) = pending else {
            return Ok(logged(provider, ConnectOutcome::Expired));
        };
        if let Some(error) = params.error {
            let refused = matches!(
                error.as_str(),
                "access_denied" | "consent_required" | "interaction_required"
            );
            let outcome = if refused {
                ConnectOutcome::Denied
            } else {
                ConnectOutcome::Failed
            };
            return Ok(logged(provider, outcome));
        }
        let Some(code) = params.code else {
            return Ok(logged(provider, ConnectOutcome::Failed));
        };
        let Some(oauth) = deps.mail.oauth(provider) else {
            return Ok(logged(provider, ConnectOutcome::Failed));
        };

        let granted = match oauth.exchange(&code, pending.code_verifier.expose()).await {
            Ok(granted) => granted,
            Err(err) => {
                let outcome = match &err {
                    MailProviderError::Unavailable { .. } => ConnectOutcome::Unavailable,
                    MailProviderError::Rejected { detail } if detail == SCOPE_MISSING => {
                        ConnectOutcome::ScopeMissing
                    }
                    _ => ConnectOutcome::Failed,
                };
                tracing::warn!(
                    provider = provider.as_code(),
                    outcome = outcome.as_code(),
                    detail = error_detail(&err),
                    "authorization code exchange failed"
                );
                return Ok(outcome);
            }
        };

        if let Some(expected) = pending.reconnect {
            let refused = match deps.accounts.get(expected).await? {
                None => Some(ConnectOutcome::Failed),
                Some(account) if account.email != granted.email => {
                    Some(ConnectOutcome::AccountMismatch)
                }
                Some(_) => None,
            };
            if let Some(outcome) = refused {
                tracing::info!(
                    provider = provider.as_code(),
                    outcome = outcome.as_code(),
                    account = expected.get(),
                    "reconnection refused"
                );
                if deps
                    .accounts
                    .find_by_email(provider, &granted.email)
                    .await?
                    .is_none()
                {
                    revoke_best_effort(deps, oauth.as_ref(), &granted.credentials, provider).await;
                }
                return Ok(outcome);
            }
        }

        // The repository sets the id and turns the action into
        // `Reconnected` when the account existed.
        let audit = AuditEntry::new(
            deps.clock.now(),
            &pending.actor,
            Resource::Account,
            AuditAction::Added,
        )
        .resource_label(granted.email.as_str());
        let upserted = match deps
            .accounts
            .upsert_connected(
                provider,
                &granted.email,
                &granted.credentials,
                deps.clock.now(),
                audit,
            )
            .await
        {
            Ok(upserted) => upserted,
            Err(err) => {
                // The grant is neither stored nor usable: revoke it, unless
                // an account holds that address (or the lookup fails: then
                // revoking could end a grant in use).
                if matches!(
                    deps.accounts.find_by_email(provider, &granted.email).await,
                    Ok(None)
                ) {
                    revoke_best_effort(deps, oauth.as_ref(), &granted.credentials, provider).await;
                }
                return Err(err);
            }
        };
        let (outcome, id) = match upserted {
            Upserted::Added(id) => (ConnectOutcome::Connected, Some(id)),
            Upserted::Reconnected(id) => (ConnectOutcome::Reconnected, Some(id)),
            Upserted::Removing => (ConnectOutcome::AccountRemoving, None),
        };
        if id.is_some() {
            deps.events.publish(Event::AccountsChanged);
        }
        tracing::info!(
            provider = provider.as_code(),
            outcome = outcome.as_code(),
            account = id.map(|id| id.get()),
            "connection finished"
        );
        Ok(outcome)
    }
}

fn logged(provider: ProviderKind, outcome: ConnectOutcome) -> ConnectOutcome {
    tracing::info!(
        provider = provider.as_code(),
        outcome = outcome.as_code(),
        "connection finished"
    );
    outcome
}

/// The adapter's code of an error: never input, never a secret.
pub(crate) fn error_detail(err: &MailProviderError) -> &str {
    match err {
        MailProviderError::Unavailable { detail, .. }
        | MailProviderError::Reconnect { detail, .. }
        | MailProviderError::Rejected { detail }
        | MailProviderError::Failed { detail } => detail,
        MailProviderError::NotFound => "not_found",
        MailProviderError::TooLarge => "mail_too_large",
    }
}

/// Revokes `credentials` within [`REVOKE_TIMEOUT`]; an error or a timeout
/// is logged as a code and otherwise ignored.
pub(crate) async fn revoke_best_effort(
    deps: &Deps,
    oauth: &dyn OAuthConnector,
    credentials: &ProviderCredentials,
    provider: ProviderKind,
) {
    match select(
        oauth.revoke(credentials),
        deps.sleeper.sleep(REVOKE_TIMEOUT),
    )
    .await
    {
        Either::Left((Ok(()), _)) => {}
        Either::Left((Err(err), _)) => tracing::warn!(
            provider = provider.as_code(),
            detail = error_detail(&err),
            "revocation failed"
        ),
        Either::Right(_) => tracing::warn!(
            provider = provider.as_code(),
            detail = "timeout",
            "revocation failed"
        ),
    }
}

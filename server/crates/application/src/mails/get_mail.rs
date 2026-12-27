use domain::{FormattedFacts, MailId, may_show_formatted};
use ports::{MailDetail, RepositoryError};

use super::process_mail::BODY_MAX_CHARS;
use crate::Deps;

/// A mail and what its reader needs to know to show it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpenedMail {
    pub detail: MailDetail,
    /// The mail may be shown as HTML.
    pub formatted: bool,
    /// The stored text reached its limit, so it may have been cut.
    pub text_truncated: bool,
}

/// Reads one mail from the index; the mailbox is not asked.
pub struct GetMail(Deps);

impl GetMail {
    pub fn new(deps: Deps) -> Self {
        GetMail(deps)
    }

    /// `None` for a mail `MailQueries::detail` does not give.
    pub async fn execute(&self, id: MailId) -> Result<Option<OpenedMail>, RepositoryError> {
        let detail = self.0.mail_queries.detail(id).await?;
        Ok(detail.map(opened))
    }
}

fn opened(detail: MailDetail) -> OpenedMail {
    let formatted = may_show_formatted(&FormattedFacts {
        location: &detail.mail.location,
        is_phishing: detail.mail.is_phishing,
        review: detail.review,
        seen_in_junk: detail.seen_in_junk,
        category: detail.mail.category.as_ref(),
    });
    let text_truncated = detail
        .text
        .as_ref()
        .is_some_and(|text| text.chars().count() >= BODY_MAX_CHARS);
    OpenedMail {
        detail,
        formatted,
        text_truncated,
    }
}

#[cfg(test)]
mod tests {
    use chrono::{TimeZone, Utc};
    use domain::{AccountId, Location, Review};
    use ports::MailSummary;

    use super::*;
    use crate::testing::InMemoryMailQueries;

    fn detail(id: i64) -> MailDetail {
        MailDetail {
            mail: MailSummary {
                id: MailId::new(id),
                account: AccountId::new(1),
                received_at: Utc.with_ymd_and_hms(2026, 12, 8, 9, 0, 0).unwrap(),
                sender: None,
                sender_name: None,
                recipients: vec![],
                subject: "Invented".into(),
                location: Location::Inbox,
                sent: false,
                category: None,
                is_phishing: false,
                is_read: None,
                locked: false,
                gone: false,
                summary: None,
                preview: String::new(),
            },
            authenticated: false,
            reason: None,
            gone_since: None,
            text: None,
            seen_in_junk: false,
            review: None,
        }
    }

    async fn opened_mail(detail: MailDetail) -> OpenedMail {
        let id = detail.mail.id;
        let queries = InMemoryMailQueries::new();
        queries.add_detail(detail);
        let mut deps = crate::sync::account::tests::fixture().deps;
        deps.mail_queries = queries;
        GetMail::new(deps).execute(id).await.unwrap().unwrap()
    }

    #[tokio::test]
    async fn formatted_follows_the_rule() {
        let seen_in_junk = MailDetail {
            seen_in_junk: true,
            ..detail(1)
        };
        assert!(!opened_mail(seen_in_junk.clone()).await.formatted);
        let rescued = MailDetail {
            review: Some(Review::Rescued),
            ..seen_in_junk
        };
        assert!(opened_mail(rescued).await.formatted);
    }

    #[tokio::test]
    async fn a_text_at_the_limit_counts_as_truncated() {
        for (length, truncated) in [(49_999, false), (50_000, true)] {
            let mail = MailDetail {
                // Two bytes each: the limit counts characters.
                text: Some("é".repeat(length)),
                ..detail(1)
            };
            assert_eq!(
                opened_mail(mail).await.text_truncated,
                truncated,
                "{length}"
            );
        }
        assert!(!opened_mail(detail(1)).await.text_truncated);
    }
}

//! Bridge's own ids of the mails, folder by folder.
//!
//! A mail read in a folder does not say which labels it carries: a label
//! is another folder holding the same mail. `X-Pm-Internal-Id`, which
//! Bridge writes on every message, matches the two.

use std::collections::{BTreeMap, HashMap, HashSet};

use ports::MailProviderError;

use crate::connection::Connection;
use crate::headers;

const ITEMS: &str = "(UID BODY.PEEK[HEADER.FIELDS (X-PM-INTERNAL-ID)])";

/// The header that holds Bridge's id of a mail.
pub(crate) const INTERNAL_ID: &str = "x-pm-internal-id";

/// What is known of one folder. Kept between passes: only the mails added
/// since are read again.
#[derive(Debug, Default)]
pub(crate) struct FolderIndex {
    uid_validity: u32,
    ids: BTreeMap<u32, String>,
}

impl FolderIndex {
    /// Brings the index up to date with the folder, and opens it.
    async fn refresh(
        &mut self,
        connection: &mut Connection,
        mailbox: &str,
    ) -> Result<(), MailProviderError> {
        let opened = connection.examine(mailbox).await?;
        if opened.uid_validity != self.uid_validity {
            *self = Self {
                uid_validity: opened.uid_validity,
                ids: BTreeMap::new(),
            };
        }
        let known = self.ids.last_key_value().map_or(0, |(uid, _)| *uid);
        let next = known.saturating_add(1);
        if opened.exists > 0 && opened.uid_next.is_none_or(|uid_next| uid_next > next) {
            let added = connection.fetch_set(&format!("{next}:*"), ITEMS).await?;
            for (uid, mail) in added {
                // `n:*` always names the last mail, even an older one.
                if uid > known
                    && let Some(id) = headers::first(&headers::parse(mail.content()), INTERNAL_ID)
                {
                    self.ids.insert(uid, id.to_owned());
                }
            }
        }
        if self.ids.len() != opened.exists as usize {
            let present: HashSet<u32> = connection.search("ALL").await?.into_iter().collect();
            self.ids.retain(|uid, _| present.contains(uid));
        }
        Ok(())
    }
}

/// The folders of one account.
pub(crate) type AccountIndex = HashMap<String, FolderIndex>;

/// The mails of `mailbox` now: the folder's `UIDVALIDITY`, and Bridge's id
/// by UID. A folder gone meanwhile holds none.
pub(crate) async fn read<'a>(
    index: &'a mut AccountIndex,
    connection: &mut Connection,
    mailbox: &str,
) -> Result<(u32, &'a BTreeMap<u32, String>), MailProviderError> {
    let folder = index.entry(mailbox.to_owned()).or_default();
    match folder.refresh(connection, mailbox).await {
        Ok(()) => {}
        Err(MailProviderError::NotFound) => folder.ids.clear(),
        Err(error) => return Err(error),
    }
    Ok((folder.uid_validity, &folder.ids))
}

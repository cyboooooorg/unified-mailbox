//! What Bridge's mails are, folder by folder: Bridge's own id, and the
//! `Message-ID`.
//!
//! A mail read in a folder does not say which labels it carries: a label
//! is another folder holding the same mail. `X-Pm-Internal-Id`, which
//! Bridge writes on every message, matches the two. The `Message-ID` is
//! kept too: Bridge reads every message whole to search a header.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use domain::MessageKey;
use ports::MailProviderError;
use tokio::sync::Mutex;

use crate::connection::{Connection, Opened};
use crate::{headers, message};

const ITEMS: &str = "(UID BODY.PEEK[HEADER.FIELDS (X-PM-INTERNAL-ID MESSAGE-ID)])";

/// How many mails are read at once. Each batch is kept, so that a first
/// reading cut short goes on where it stopped.
const BATCH: usize = 100;

/// The header that holds Bridge's id of a mail.
pub(crate) const INTERNAL_ID: &str = "x-pm-internal-id";

#[derive(Debug)]
pub(crate) struct Indexed {
    pub internal: Option<String>,
    pub key: Option<MessageKey>,
}

/// What is known of one folder. Kept between passes: only the mails added
/// since are read again.
#[derive(Clone, Debug, Default)]
pub(crate) struct FolderIndex {
    uid_validity: u32,
    pub mails: BTreeMap<u32, Arc<Indexed>>,
}

/// The folders of one account.
pub(crate) type AccountIndex = HashMap<String, FolderIndex>;

/// The mails of `mailbox` now, those flagged as deleted left out.
///
/// The index is locked only to copy a folder out and back: two sessions
/// never wait for each other's server.
pub(crate) async fn read(
    index: &Mutex<AccountIndex>,
    connection: &mut Connection,
    mailbox: &str,
) -> Result<(Opened, FolderIndex), MailProviderError> {
    let opened = connection.examine(mailbox).await?;
    let held = index.lock().await.get(mailbox).cloned();
    let mut folder = held
        .filter(|held| held.uid_validity == opened.uid_validity)
        .unwrap_or(FolderIndex {
            uid_validity: opened.uid_validity,
            mails: BTreeMap::new(),
        });
    let present = match opened.exists {
        0 => Vec::new(),
        _ => connection.search("UNDELETED").await?,
    };
    folder
        .mails
        .retain(|uid, _| present.binary_search(uid).is_ok());
    let missing: Vec<u32> = present
        .into_iter()
        .filter(|uid| !folder.mails.contains_key(uid))
        .collect();
    for batch in missing.chunks(BATCH) {
        let read = connection.fetch(batch, ITEMS).await?;
        let read = read.into_iter().map(|(uid, mail)| {
            let headers = headers::parse(mail.content());
            let indexed = Indexed {
                internal: headers::first(&headers, INTERNAL_ID).map(str::to_owned),
                key: message::message_key(&headers),
            };
            (uid, Arc::new(indexed))
        });
        folder.mails.extend(read);
        index
            .lock()
            .await
            .insert(mailbox.to_owned(), folder.clone());
    }
    index
        .lock()
        .await
        .insert(mailbox.to_owned(), folder.clone());
    Ok((opened, folder))
}

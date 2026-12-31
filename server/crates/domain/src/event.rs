//! Events the server pushes to the connected clients.

use crate::{BudgetAlert, DeviceId, Job};

/// Something that happened and that clients may want to know at once.
#[derive(Clone, Debug)]
pub enum Event {
    /// A job started, progressed or ended.
    Job(Job),
    /// A device was paired: clients reload the device list.
    DevicePaired(DeviceId),
    /// A device was revoked: its streams must close.
    DeviceRevoked(DeviceId),
    /// A setting changed: clients reload the settings.
    SettingsChanged,
    /// A tag was created, edited or deleted: clients reload the tags.
    TagsChanged,
    /// An account was added, reconnected, removed or needs reconnecting:
    /// clients reload the accounts.
    AccountsChanged,
    /// A trusted sender was added or removed: clients reload the list.
    TrustedSendersChanged,
    /// The monthly classifier budget crossed a threshold: clients reload
    /// the classifier status.
    ClassifierBudget(BudgetAlert),
    /// The sync state changed (a cycle ended, pause toggled): clients
    /// reload what the sync shows.
    SyncChanged,
    /// Mails arrived, changed or left the index: clients reload the lists
    /// of mails they show.
    MailsChanged,
    /// A one-time code came: clients reload the codes.
    CodesChanged,
}

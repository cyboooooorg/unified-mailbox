//! Events the server pushes to the connected clients.

use crate::{BudgetAlert, DeviceId, Job};

/// Something that happened and that clients may want to know at once.
#[derive(Clone, Debug)]
pub enum Event {
    /// A job started, progressed or ended.
    Job(Job),
    /// A device was revoked: its streams must close.
    DeviceRevoked(DeviceId),
    /// A setting changed: clients reload the settings.
    SettingsChanged,
    /// A tag was created, edited or deleted: clients reload the tags.
    TagsChanged,
    /// A trusted sender was added or removed: clients reload the list.
    TrustedSendersChanged,
    /// The monthly classifier budget crossed a threshold: clients reload
    /// the classifier status.
    ClassifierBudget(BudgetAlert),
}

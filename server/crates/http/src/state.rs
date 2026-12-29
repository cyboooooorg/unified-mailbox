use std::sync::Arc;
use std::time::Duration;

use application::sync::{GetSyncStatus, RequestResync, RequestSync, SetSyncPaused};
use application::{
    AddTrustedSender, AuthenticateDevice, ClassifierStatus, ConnectWithPassword, CountMails,
    CountSenders, CreatePairingCode, CreateTag, DeleteTag, Deps, DeviceIsActive, EffectiveMode,
    FinishConnect, GetJob, GetLanguage, GetMail, ListAccounts, ListActiveJobs, ListAudit,
    ListDevices, ListMailFolders, ListMails, ListTags, ListTrustedSenders, MarkManyRead, MarkRead,
    OpenMailView, PairDevice, ReadMailImage, ReadMailView, ReconnectWithPassword, RemoveAccount,
    RemoveTrustedSender, RevokeDevice, SetHistory, SetLanguage, SetMode, StartConnect,
    StartReconnect, SubscribeEvents, UpdateTag,
};

/// The use cases the routes call, built once in `app`.
#[derive(Clone)]
pub struct AppState {
    pub create_pairing_code: Arc<CreatePairingCode>,
    pub pair_device: Arc<PairDevice>,
    pub authenticate_device: Arc<AuthenticateDevice>,
    pub list_devices: Arc<ListDevices>,
    pub revoke_device: Arc<RevokeDevice>,
    pub device_is_active: Arc<DeviceIsActive>,
    pub get_job: Arc<GetJob>,
    pub list_active_jobs: Arc<ListActiveJobs>,
    pub subscribe_events: Arc<SubscribeEvents>,
    pub get_language: Arc<GetLanguage>,
    pub set_language: Arc<SetLanguage>,
    pub effective_mode: Arc<EffectiveMode>,
    pub set_mode: Arc<SetMode>,
    pub list_tags: Arc<ListTags>,
    pub create_tag: Arc<CreateTag>,
    pub update_tag: Arc<UpdateTag>,
    pub delete_tag: Arc<DeleteTag>,
    pub list_audit: Arc<ListAudit>,
    pub list_mails: Arc<ListMails>,
    pub count_mails: Arc<CountMails>,
    pub count_senders: Arc<CountSenders>,
    pub get_mail: Arc<GetMail>,
    pub open_mail_view: Arc<OpenMailView>,
    pub read_mail_view: Arc<ReadMailView>,
    pub read_mail_image: Arc<ReadMailImage>,
    pub mark_read: Arc<MarkRead>,
    pub mark_many_read: Arc<MarkManyRead>,
    pub list_mail_folders: Arc<ListMailFolders>,
    pub list_trusted_senders: Arc<ListTrustedSenders>,
    pub add_trusted_sender: Arc<AddTrustedSender>,
    pub remove_trusted_sender: Arc<RemoveTrustedSender>,
    pub classifier_status: Arc<ClassifierStatus>,
    pub list_accounts: Arc<ListAccounts>,
    pub start_connect: Arc<StartConnect>,
    pub start_reconnect: Arc<StartReconnect>,
    pub finish_connect: Arc<FinishConnect>,
    pub connect_with_password: Arc<ConnectWithPassword>,
    pub reconnect_with_password: Arc<ReconnectWithPassword>,
    pub remove_account: Arc<RemoveAccount>,
    pub set_history: Arc<SetHistory>,
    pub get_sync_status: Arc<GetSyncStatus>,
    pub set_sync_paused: Arc<SetSyncPaused>,
    pub request_sync: Arc<RequestSync>,
    pub request_resync: Arc<RequestResync>,
    /// Turns `true` when the server starts shutting down.
    pub shutdown: tokio::sync::watch::Receiver<bool>,
    /// How often an idle event stream sends a ping.
    pub ping_interval: Duration,
}

impl AppState {
    pub fn new(deps: Deps, shutdown: tokio::sync::watch::Receiver<bool>) -> AppState {
        AppState {
            create_pairing_code: Arc::new(CreatePairingCode::new(deps.clone())),
            pair_device: Arc::new(PairDevice::new(deps.clone())),
            authenticate_device: Arc::new(AuthenticateDevice::new(deps.clone())),
            list_devices: Arc::new(ListDevices::new(deps.clone())),
            revoke_device: Arc::new(RevokeDevice::new(deps.clone())),
            device_is_active: Arc::new(DeviceIsActive::new(deps.clone())),
            get_job: Arc::new(GetJob::new(deps.clone())),
            list_active_jobs: Arc::new(ListActiveJobs::new(deps.clone())),
            subscribe_events: Arc::new(SubscribeEvents::new(deps.clone())),
            get_language: Arc::new(GetLanguage::new(deps.clone())),
            set_language: Arc::new(SetLanguage::new(deps.clone())),
            effective_mode: Arc::new(EffectiveMode::new(deps.clone())),
            set_mode: Arc::new(SetMode::new(deps.clone())),
            list_tags: Arc::new(ListTags::new(deps.clone())),
            create_tag: Arc::new(CreateTag::new(deps.clone())),
            update_tag: Arc::new(UpdateTag::new(deps.clone())),
            delete_tag: Arc::new(DeleteTag::new(deps.clone())),
            list_audit: Arc::new(ListAudit::new(deps.clone())),
            list_mails: Arc::new(ListMails::new(deps.clone())),
            count_mails: Arc::new(CountMails::new(deps.clone())),
            count_senders: Arc::new(CountSenders::new(deps.clone())),
            get_mail: Arc::new(GetMail::new(deps.clone())),
            open_mail_view: Arc::new(OpenMailView::new(deps.clone())),
            read_mail_view: Arc::new(ReadMailView::new(deps.clone())),
            read_mail_image: Arc::new(ReadMailImage::new(deps.clone())),
            mark_read: Arc::new(MarkRead::new(deps.clone())),
            mark_many_read: Arc::new(MarkManyRead::new(deps.clone())),
            list_mail_folders: Arc::new(ListMailFolders::new(deps.clone())),
            list_trusted_senders: Arc::new(ListTrustedSenders::new(deps.clone())),
            add_trusted_sender: Arc::new(AddTrustedSender::new(deps.clone())),
            remove_trusted_sender: Arc::new(RemoveTrustedSender::new(deps.clone())),
            list_accounts: Arc::new(ListAccounts::new(deps.clone())),
            start_connect: Arc::new(StartConnect::new(deps.clone())),
            start_reconnect: Arc::new(StartReconnect::new(deps.clone())),
            finish_connect: Arc::new(FinishConnect::new(deps.clone())),
            connect_with_password: Arc::new(ConnectWithPassword::new(deps.clone())),
            reconnect_with_password: Arc::new(ReconnectWithPassword::new(deps.clone())),
            remove_account: Arc::new(RemoveAccount::new(deps.clone())),
            set_history: Arc::new(SetHistory::new(deps.clone())),
            get_sync_status: Arc::new(GetSyncStatus::new(deps.clone())),
            set_sync_paused: Arc::new(SetSyncPaused::new(deps.clone())),
            request_sync: Arc::new(RequestSync::new(deps.clone())),
            request_resync: Arc::new(RequestResync::new(deps.clone())),
            classifier_status: Arc::new(ClassifierStatus::new(deps)),
            shutdown,
            ping_interval: Duration::from_secs(15),
        }
    }

    pub fn with_ping_interval(mut self, ping_interval: Duration) -> AppState {
        self.ping_interval = ping_interval;
        self
    }
}

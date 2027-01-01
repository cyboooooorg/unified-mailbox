//! In-memory test doubles of the ports, for the use case tests and, through
//! the `testing` feature, for other crates' tests. Never used in the
//! server binary.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Mutex;

use async_trait::async_trait;
use chrono::{DateTime, TimeDelta, Utc};
use domain::{
    AccountId, AuditEntry, AuditValue, BudgetAlert, Changes, Cost, Details, Device, DeviceId,
    EmailAddress, Event, Job, JobId, JobProgress, JobStatus, Language, Location, MailId, Mode,
    Month, ProviderMailId, Tag, TagDescription, TagKey, TagName, TrustedPattern, default_tags,
};
use futures_core::stream::BoxStream;
use futures_util::StreamExt;
use ports::{
    ActionResult, AuditLog, AuditPage, AuditQuery, BusMessage, Classifier, ClassifierError,
    ClassifierOutcome, ClassifierSpendRepository, ClassifyRequest, Clock, DeviceRepository,
    EventBus, Inserted, JobRepository, KnownSenders, MailRepository, MonthSpend, NewDevice, NewJob,
    NewMail, NewPairingCode, PendingMail, ReconcileRow, RecordError, RepositoryError,
    SecretGenerator, SettingsRepository, StoredPattern, TagDeleted, TagRepository, TagUpdate,
    TagWriteError, TrustedSenderRepository, TrustedSenderWriteError,
};

/// A clock that stays at the instant it is given until moved.
#[derive(Debug)]
pub struct FixedClock(Mutex<DateTime<Utc>>);

impl FixedClock {
    pub fn new(now: DateTime<Utc>) -> FixedClock {
        FixedClock(Mutex::new(now))
    }

    pub fn set(&self, now: DateTime<Utc>) {
        *self.0.lock().unwrap() = now;
    }

    pub fn advance(&self, by: TimeDelta) {
        *self.0.lock().unwrap() += by;
    }
}

impl Clock for FixedClock {
    fn now(&self) -> DateTime<Utc> {
        *self.0.lock().unwrap()
    }
}

/// Fills each buffer with one counter byte: `0x01` on the first call,
/// `0x02` on the second… so successive secrets differ and are predictable.
#[derive(Debug, Default)]
pub struct SeqSecrets(Mutex<u8>);

impl SeqSecrets {
    pub fn new() -> SeqSecrets {
        SeqSecrets::default()
    }
}

impl SecretGenerator for SeqSecrets {
    fn fill(&self, buf: &mut [u8]) {
        let mut counter = self.0.lock().unwrap();
        *counter = counter.wrapping_add(1);
        buf.fill(*counter);
    }
}

#[derive(Debug)]
struct StoredCode {
    hash: String,
    expires_at: DateTime<Utc>,
    created_by: Option<DeviceId>,
    used: bool,
}

#[derive(Debug)]
struct StoredDevice {
    device: Device,
    token_hash: String,
}

#[derive(Debug, Default)]
struct State {
    codes: Vec<StoredCode>,
    devices: Vec<StoredDevice>,
    touches: usize,
    lookups: usize,
    fail_touch: bool,
    fail_reads: bool,
    audit: Vec<AuditEntry>,
}

/// A [`DeviceRepository`] in memory. Ids start at 1. Like the SQLite
/// adapter, it records the audit entry of each write that changed a row,
/// completed with the new device's id or the revoked device's name.
#[derive(Debug, Default)]
pub struct InMemoryDevices(Mutex<State>);

impl InMemoryDevices {
    pub fn new() -> InMemoryDevices {
        InMemoryDevices::default()
    }

    /// How many times `touch_last_seen` was called.
    pub fn touch_count(&self) -> usize {
        self.0.lock().unwrap().touches
    }

    /// How many times `find_active_by_token_hash` was called.
    pub fn lookup_count(&self) -> usize {
        self.0.lock().unwrap().lookups
    }

    /// Makes `touch_last_seen` fail (or work again).
    pub fn fail_touch(&self, fail: bool) {
        self.0.lock().unwrap().fail_touch = fail;
    }

    /// Makes the lookups (`find_active_by_token_hash`, `list_active`) fail
    /// (or work again).
    pub fn fail_reads(&self, fail: bool) {
        self.0.lock().unwrap().fail_reads = fail;
    }

    /// The audit entries of the writes that went through, oldest first.
    pub fn audit_entries(&self) -> Vec<AuditEntry> {
        self.0.lock().unwrap().audit.clone()
    }

    /// The token hashes of every stored device, revoked ones included.
    pub fn stored_token_hashes(&self) -> Vec<String> {
        let state = self.0.lock().unwrap();
        state.devices.iter().map(|d| d.token_hash.clone()).collect()
    }
}

fn failure(detail: &str) -> RepositoryError {
    RepositoryError(detail.into())
}

#[async_trait]
impl DeviceRepository for InMemoryDevices {
    async fn insert_pairing_code(
        &self,
        code: NewPairingCode,
        audit: &AuditEntry,
    ) -> Result<(), RepositoryError> {
        let mut state = self.0.lock().unwrap();
        state.audit.push(audit.clone());
        state
            .codes
            .retain(|c| !c.used && code.created_at < c.expires_at);
        state.codes.push(StoredCode {
            hash: code.code_hash,
            expires_at: code.expires_at,
            created_by: code.created_by,
            used: false,
        });
        Ok(())
    }

    async fn redeem_pairing_code(
        &self,
        code_hash: &str,
        now: DateTime<Utc>,
        device: NewDevice,
        audit: AuditEntry,
    ) -> Result<Option<Device>, RepositoryError> {
        let mut state = self.0.lock().unwrap();
        let revoked: Vec<DeviceId> = state
            .devices
            .iter()
            .filter(|d| d.device.revoked_at.is_some())
            .map(|d| d.device.id)
            .collect();
        let Some(code) = state.codes.iter_mut().find(|c| {
            c.hash == code_hash
                && !c.used
                && now < c.expires_at
                && c.created_by.is_none_or(|by| !revoked.contains(&by))
        }) else {
            return Ok(None);
        };
        code.used = true;
        let id = DeviceId::new(state.devices.len() as i64 + 1);
        let stored = Device {
            id,
            name: device.name,
            created_at: device.created_at,
            last_seen_at: None,
            revoked_at: None,
        };
        state.devices.push(StoredDevice {
            device: stored.clone(),
            token_hash: device.token_hash,
        });
        let mut audit = audit.resource_id(id.get().to_string());
        audit.actor.id = Some(id.get().to_string());
        state.audit.push(audit);
        Ok(Some(stored))
    }

    async fn find_active_by_token_hash(
        &self,
        token_hash: &str,
    ) -> Result<Option<Device>, RepositoryError> {
        let mut state = self.0.lock().unwrap();
        state.lookups += 1;
        if state.fail_reads {
            return Err(failure("secret detail of the lookup"));
        }
        Ok(state
            .devices
            .iter()
            .find(|d| d.token_hash == token_hash && d.device.revoked_at.is_none())
            .map(|d| d.device.clone()))
    }

    async fn touch_last_seen(
        &self,
        id: DeviceId,
        at: DateTime<Utc>,
    ) -> Result<(), RepositoryError> {
        let mut state = self.0.lock().unwrap();
        state.touches += 1;
        if state.fail_touch {
            return Err(failure("secret detail of the touch"));
        }
        if let Some(d) = state.devices.iter_mut().find(|d| d.device.id == id) {
            d.device.last_seen_at = Some(at);
        }
        Ok(())
    }

    async fn list_active(&self) -> Result<Vec<Device>, RepositoryError> {
        let state = self.0.lock().unwrap();
        if state.fail_reads {
            return Err(failure("secret detail of the listing"));
        }
        let mut active: Vec<Device> = state
            .devices
            .iter()
            .filter(|d| d.device.revoked_at.is_none())
            .map(|d| d.device.clone())
            .collect();
        active.sort_by_key(|d| (d.created_at, d.id.get()));
        Ok(active)
    }

    async fn revoke(
        &self,
        id: DeviceId,
        at: DateTime<Utc>,
        audit: AuditEntry,
    ) -> Result<bool, RepositoryError> {
        let mut state = self.0.lock().unwrap();
        let Some(d) = state
            .devices
            .iter_mut()
            .find(|d| d.device.id == id && d.device.revoked_at.is_none())
        else {
            return Ok(false);
        };
        d.device.revoked_at = Some(at);
        let name = d.device.name.as_str().to_owned();
        state.codes.retain(|c| c.used || c.created_by != Some(id));
        state
            .audit
            .push(audit.resource_id(id.get().to_string()).resource_label(name));
        Ok(true)
    }
}

#[derive(Debug, Default)]
struct JobsState {
    jobs: Vec<Job>,
    saves: usize,
    fail_writes: bool,
    fail_next_create: bool,
}

/// A [`JobRepository`] in memory. Ids start at 1.
#[derive(Debug, Default)]
pub struct InMemoryJobs(Mutex<JobsState>);

impl InMemoryJobs {
    pub fn new() -> InMemoryJobs {
        InMemoryJobs::default()
    }

    /// Makes every write (`create`, `save_progress`, `finish`,
    /// `interrupt_running`, `delete_finished_before`) fail, or work again.
    pub fn fail_writes(&self, fail: bool) {
        self.0.lock().unwrap().fail_writes = fail;
    }

    /// Makes the next `create`, and only that one, fail.
    pub fn fail_next_create(&self) {
        self.0.lock().unwrap().fail_next_create = true;
    }

    /// How many times `save_progress` was called, failed calls included.
    pub fn save_count(&self) -> usize {
        self.0.lock().unwrap().saves
    }

    /// Stores a job as it is, to set up a state.
    pub fn insert(&self, job: Job) {
        self.0.lock().unwrap().jobs.push(job);
    }
}

#[async_trait]
impl JobRepository for InMemoryJobs {
    async fn create(&self, job: NewJob) -> Result<Job, RepositoryError> {
        let mut state = self.0.lock().unwrap();
        if state.fail_writes || std::mem::take(&mut state.fail_next_create) {
            return Err(failure("secret detail of the creation"));
        }
        let id = JobId::new(state.jobs.iter().map(|j| j.id.get()).max().unwrap_or(0) + 1);
        let stored = Job {
            id,
            kind: job.kind,
            status: JobStatus::Running,
            progress: JobProgress {
                done: 0,
                failed: 0,
                total: job.total,
                counters: Default::default(),
            },
            error: None,
            created_at: job.created_at,
            finished_at: None,
        };
        state.jobs.push(stored.clone());
        Ok(stored)
    }

    async fn save_progress(&self, id: JobId, progress: JobProgress) -> Result<(), RepositoryError> {
        let mut state = self.0.lock().unwrap();
        state.saves += 1;
        if state.fail_writes {
            return Err(failure("secret detail of the save"));
        }
        if let Some(job) = state.jobs.iter_mut().find(|j| j.id == id) {
            job.progress = progress;
        }
        Ok(())
    }

    async fn finish(
        &self,
        id: JobId,
        status: JobStatus,
        progress: JobProgress,
        error: Option<String>,
        at: DateTime<Utc>,
    ) -> Result<(), RepositoryError> {
        let mut state = self.0.lock().unwrap();
        if state.fail_writes {
            return Err(failure("secret detail of the end"));
        }
        if let Some(job) = state.jobs.iter_mut().find(|j| j.id == id) {
            job.status = status;
            job.progress = progress;
            job.error = error;
            job.finished_at = Some(at);
        }
        Ok(())
    }

    async fn get(&self, id: JobId) -> Result<Option<Job>, RepositoryError> {
        let state = self.0.lock().unwrap();
        Ok(state.jobs.iter().find(|j| j.id == id).cloned())
    }

    async fn list_running(&self) -> Result<Vec<Job>, RepositoryError> {
        let state = self.0.lock().unwrap();
        let mut running: Vec<Job> = state
            .jobs
            .iter()
            .filter(|j| j.status == JobStatus::Running)
            .cloned()
            .collect();
        running.sort_by_key(|j| (j.created_at, j.id.get()));
        Ok(running)
    }

    async fn interrupt_running(&self, at: DateTime<Utc>) -> Result<u64, RepositoryError> {
        let mut state = self.0.lock().unwrap();
        if state.fail_writes {
            return Err(failure("secret detail of the interruption"));
        }
        let mut count = 0;
        for job in state
            .jobs
            .iter_mut()
            .filter(|j| j.status == JobStatus::Running)
        {
            job.status = JobStatus::Interrupted;
            job.finished_at = Some(at);
            count += 1;
        }
        Ok(count)
    }

    async fn delete_finished_before(&self, before: DateTime<Utc>) -> Result<u64, RepositoryError> {
        let mut state = self.0.lock().unwrap();
        if state.fail_writes {
            return Err(failure("secret detail of the purge"));
        }
        let kept = state.jobs.len();
        state
            .jobs
            .retain(|j| !j.finished_at.is_some_and(|at| at < before));
        Ok((kept - state.jobs.len()) as u64)
    }
}

/// An [`EventBus`] that records what is published. Its `subscribe` returns
/// an empty stream.
#[derive(Debug, Default)]
pub struct RecordingBus(Mutex<Vec<Event>>);

impl RecordingBus {
    pub fn new() -> RecordingBus {
        RecordingBus::default()
    }

    /// Everything published so far, in order.
    pub fn events(&self) -> Vec<Event> {
        self.0.lock().unwrap().clone()
    }
}

impl EventBus for RecordingBus {
    fn publish(&self, event: Event) {
        self.0.lock().unwrap().push(event);
    }

    fn subscribe(&self) -> BoxStream<'static, BusMessage> {
        futures_util::stream::empty().boxed()
    }
}

/// A [`MailQueries`](ports::MailQueries) that answers what it is given and
/// records the queries.
#[derive(Debug, Default)]
pub struct InMemoryMailQueries {
    page: Mutex<ports::MailListPage>,
    counts: Mutex<ports::MailCounts>,
    senders: Mutex<Vec<ports::SenderCount>>,
    folders: Mutex<Vec<ports::MailFolder>>,
    queries: Mutex<Vec<ports::MailListQuery>>,
    details: Mutex<Vec<ports::MailDetail>>,
    details_fail: std::sync::atomic::AtomicBool,
    grouped: Mutex<ports::ConversationListPage>,
    conversations: Mutex<Vec<(MailId, ports::Conversation)>>,
    window: Mutex<Option<domain::FollowUpWindow>>,
}

impl InMemoryMailQueries {
    pub fn new() -> std::sync::Arc<InMemoryMailQueries> {
        std::sync::Arc::default()
    }

    /// The page every later `list` returns.
    pub fn set_page(&self, page: ports::MailListPage) {
        *self.page.lock().unwrap() = page;
    }

    /// The page every later `conversations` returns.
    pub fn set_grouped(&self, page: ports::ConversationListPage) {
        *self.grouped.lock().unwrap() = page;
    }

    /// What every later `counts` returns.
    pub fn set_counts(&self, counts: ports::MailCounts) {
        *self.counts.lock().unwrap() = counts;
    }

    /// What every later `senders` returns.
    pub fn set_senders(&self, senders: Vec<ports::SenderCount>) {
        *self.senders.lock().unwrap() = senders;
    }

    /// The folders every later `folders` returns.
    pub fn set_folders(&self, folders: Vec<ports::MailFolder>) {
        *self.folders.lock().unwrap() = folders;
    }

    /// A mail that `detail` answers for its id.
    pub fn add_detail(&self, detail: ports::MailDetail) {
        self.details.lock().unwrap().push(detail);
    }

    /// What `conversation` answers for the mail `id`.
    pub fn add_conversation(&self, id: MailId, conversation: ports::Conversation) {
        self.conversations.lock().unwrap().push((id, conversation));
    }

    /// Changes a mail that `detail` answers.
    pub fn edit_detail(&self, id: MailId, edit: impl FnOnce(&mut ports::MailDetail)) {
        let mut details = self.details.lock().unwrap();
        let detail = details.iter_mut().find(|d| d.mail.id == id);
        edit(detail.expect("edit_detail: unknown mail"));
    }

    /// Forgets the mails, as when their account is being removed.
    pub fn clear_details(&self) {
        self.details.lock().unwrap().clear();
    }

    /// Every later `detail` is a storage error.
    pub fn fail_details(&self) {
        self.details_fail
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }

    /// The window the last read received.
    pub fn window(&self) -> Option<domain::FollowUpWindow> {
        *self.window.lock().unwrap()
    }

    pub fn forget_window(&self) {
        *self.window.lock().unwrap() = None;
    }

    /// The queries received, in order.
    pub fn queries(&self) -> Vec<ports::MailListQuery> {
        self.queries.lock().unwrap().clone()
    }
}

#[async_trait]
impl ports::MailQueries for InMemoryMailQueries {
    async fn list(
        &self,
        query: &ports::MailListQuery,
        window: &domain::FollowUpWindow,
    ) -> Result<ports::MailListPage, RepositoryError> {
        self.queries.lock().unwrap().push(query.clone());
        *self.window.lock().unwrap() = Some(*window);
        Ok(self.page.lock().unwrap().clone())
    }

    async fn conversations(
        &self,
        query: &ports::MailListQuery,
        window: &domain::FollowUpWindow,
    ) -> Result<ports::ConversationListPage, RepositoryError> {
        self.queries.lock().unwrap().push(query.clone());
        *self.window.lock().unwrap() = Some(*window);
        Ok(self.grouped.lock().unwrap().clone())
    }

    async fn counts(
        &self,
        query: &ports::MailListQuery,
        window: &domain::FollowUpWindow,
    ) -> Result<ports::MailCounts, RepositoryError> {
        self.queries.lock().unwrap().push(query.clone());
        *self.window.lock().unwrap() = Some(*window);
        Ok(self.counts.lock().unwrap().clone())
    }

    async fn senders(
        &self,
        query: &ports::MailListQuery,
        window: &domain::FollowUpWindow,
    ) -> Result<Vec<ports::SenderCount>, RepositoryError> {
        self.queries.lock().unwrap().push(query.clone());
        *self.window.lock().unwrap() = Some(*window);
        Ok(self.senders.lock().unwrap().clone())
    }

    async fn folders(&self) -> Result<Vec<ports::MailFolder>, RepositoryError> {
        Ok(self.folders.lock().unwrap().clone())
    }

    async fn detail(
        &self,
        id: domain::MailId,
        window: &domain::FollowUpWindow,
    ) -> Result<Option<ports::MailDetail>, RepositoryError> {
        if self.details_fail.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(RepositoryError("invented failure".into()));
        }
        *self.window.lock().unwrap() = Some(*window);
        let details = self.details.lock().unwrap();
        Ok(details.iter().find(|d| d.mail.id == id).cloned())
    }

    async fn conversation(
        &self,
        id: domain::MailId,
        window: &domain::FollowUpWindow,
    ) -> Result<Option<ports::Conversation>, RepositoryError> {
        *self.window.lock().unwrap() = Some(*window);
        let conversations = self.conversations.lock().unwrap();
        Ok(conversations
            .iter()
            .find(|(of, _)| *of == id)
            .map(|(_, one)| one.clone()))
    }
}

/// A [`MailSanitizer`](ports::MailSanitizer) that cleans nothing: the HTML
/// as it is, in one piece, without a link; `None` when it is empty.
#[derive(Debug, Default)]
pub struct PlainSanitizer;

#[async_trait]
impl ports::MailSanitizer for PlainSanitizer {
    async fn clean(&self, mail: ports::MailHtml) -> Option<ports::CleanMail> {
        (!mail.html.is_empty()).then(|| ports::CleanMail {
            pieces: vec![mail.html],
            slots: vec![],
            images: vec![],
            shown_files: vec![],
            links: vec![],
            truncated: !mail.complete,
        })
    }
}

/// A [`RemoteImages`](ports::RemoteImages) that reaches nothing: an address
/// it was not given is `unreachable`.
#[derive(Debug, Default)]
pub struct FakeRemoteImages {
    /// `None` never answers.
    images: Mutex<HashMap<String, Option<ports::RemoteImage>>>,
    asked: Mutex<Vec<String>>,
    running: std::sync::atomic::AtomicUsize,
    released: Released,
}

/// One permit for each request that [`FakeRemoteImages::release`] ends.
#[derive(Debug)]
struct Released(async_lock::Semaphore);

impl Default for Released {
    fn default() -> Released {
        Released(async_lock::Semaphore::new(0))
    }
}

impl FakeRemoteImages {
    pub fn new() -> std::sync::Arc<FakeRemoteImages> {
        std::sync::Arc::default()
    }

    pub fn serve(&self, url: &str, image: ports::RemoteImage) {
        self.images.lock().unwrap().insert(url.into(), Some(image));
    }

    /// Never answers for `url`, unless released.
    pub fn hang(&self, url: &str) {
        self.images.lock().unwrap().insert(url.into(), None);
    }

    /// Answers `count` of the requests that hang, with what is served by now.
    pub fn release(&self, count: usize) {
        self.released.0.add_permits(count);
    }

    /// The addresses asked for, in order.
    pub fn asked(&self) -> Vec<String> {
        self.asked.lock().unwrap().clone()
    }

    /// How many requests are neither answered nor given up.
    pub fn running(&self) -> usize {
        self.running.load(std::sync::atomic::Ordering::SeqCst)
    }
}

/// Counts a request until it is dropped.
struct Running<'a>(&'a std::sync::atomic::AtomicUsize);

impl Drop for Running<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    }
}

#[async_trait]
impl ports::RemoteImages for FakeRemoteImages {
    async fn fetch(&self, url: &str) -> Result<ports::RemoteImage, ports::RemoteImageError> {
        self.asked.lock().unwrap().push(url.to_owned());
        self.running
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let _running = Running(&self.running);
        loop {
            let image = self.images.lock().unwrap().get(url).cloned();
            match image {
                Some(Some(image)) => return Ok(image),
                Some(None) => self.released.0.acquire().await.forget(),
                None => return Err(ports::RemoteImageError("unreachable")),
            }
        }
    }
}

/// A [`SyncWaker`](ports::SyncWaker) that counts its wakes.
#[derive(Debug, Default)]
pub struct RecordingWaker(std::sync::atomic::AtomicUsize);

impl RecordingWaker {
    pub fn new() -> RecordingWaker {
        RecordingWaker::default()
    }

    /// How many times the loop was woken.
    pub fn wakes(&self) -> usize {
        self.0.load(std::sync::atomic::Ordering::SeqCst)
    }
}

impl ports::SyncWaker for RecordingWaker {
    fn wake(&self) {
        self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }
}

#[derive(Debug, Default)]
struct SettingsState {
    language: Option<Language>,
    /// The stored mode code; may hold a code that is not a mode.
    mode: Option<String>,
    sets: usize,
    mode_sets: usize,
    sync_paused: bool,
    audit: Vec<AuditEntry>,
    fail_reads: bool,
    fail_writes: bool,
}

/// A [`SettingsRepository`] in memory. Nothing is set at first.
#[derive(Debug, Default)]
pub struct InMemorySettings(Mutex<SettingsState>);

impl InMemorySettings {
    pub fn new() -> InMemorySettings {
        InMemorySettings::default()
    }

    /// Makes every read fail.
    pub fn fail_reads(&self) {
        self.0.lock().unwrap().fail_reads = true;
    }

    /// Makes every write fail.
    pub fn fail_writes(&self) {
        self.0.lock().unwrap().fail_writes = true;
    }

    /// The audit entries of the writes that went through, oldest first.
    pub fn audit_entries(&self) -> Vec<AuditEntry> {
        self.0.lock().unwrap().audit.clone()
    }

    /// How many times `set_language` stored a value.
    pub fn set_count(&self) -> usize {
        self.0.lock().unwrap().sets
    }

    /// Stores an unreadable mode value.
    pub fn store_raw_mode(&self, code: &str) {
        self.0.lock().unwrap().mode = Some(code.to_owned());
    }

    /// Stores a mode directly: no audit entry, not counted.
    pub fn store_mode(&self, mode: Mode) {
        self.0.lock().unwrap().mode = Some(mode.code().to_owned());
    }

    /// How many rows `set_mode` wrote, with or without an audit entry.
    pub fn mode_set_count(&self) -> usize {
        self.0.lock().unwrap().mode_sets
    }
}

#[async_trait]
impl SettingsRepository for InMemorySettings {
    async fn language(&self) -> Result<Option<Language>, RepositoryError> {
        let state = self.0.lock().unwrap();
        if state.fail_reads {
            return Err(RepositoryError("settings read failed".into()));
        }
        Ok(state.language)
    }

    async fn set_language(
        &self,
        language: Language,
        _at: DateTime<Utc>,
        audit: AuditEntry,
    ) -> Result<bool, RepositoryError> {
        let mut state = self.0.lock().unwrap();
        if state.fail_writes {
            return Err(RepositoryError("settings write failed".into()));
        }
        if state.language == Some(language) {
            return Ok(false);
        }
        let before = state.language.map(Language::as_code);
        let changes = Changes::diff([("language", before.into(), language.as_code().into())]);
        state.audit.push(audit.changes(changes));
        state.language = Some(language);
        state.sets += 1;
        Ok(true)
    }

    async fn sync_paused(&self) -> Result<bool, RepositoryError> {
        let state = self.0.lock().unwrap();
        if state.fail_reads {
            return Err(RepositoryError("settings read failed".into()));
        }
        Ok(state.sync_paused)
    }

    async fn set_sync_paused(
        &self,
        paused: bool,
        _at: DateTime<Utc>,
        audit: AuditEntry,
    ) -> Result<bool, RepositoryError> {
        let mut state = self.0.lock().unwrap();
        if state.fail_writes {
            return Err(RepositoryError("settings write failed".into()));
        }
        if state.sync_paused == paused {
            return Ok(false);
        }
        let changes = Changes::diff([(
            "autosync_paused",
            AuditValue::Bool(state.sync_paused),
            AuditValue::Bool(paused),
        )]);
        state.audit.push(audit.changes(changes));
        state.sync_paused = paused;
        Ok(true)
    }

    async fn mode(&self) -> Result<Option<Mode>, RepositoryError> {
        let state = self.0.lock().unwrap();
        if state.fail_reads {
            return Err(RepositoryError("settings read failed".into()));
        }
        state
            .mode
            .as_deref()
            .map(|code| {
                Mode::from_code(code)
                    .ok_or_else(|| RepositoryError("stored mode is invalid".into()))
            })
            .transpose()
    }

    async fn set_mode(
        &self,
        mode: Mode,
        default: Mode,
        _at: DateTime<Utc>,
        audit: AuditEntry,
    ) -> Result<bool, RepositoryError> {
        let mut state = self.0.lock().unwrap();
        if state.fail_writes {
            return Err(RepositoryError("settings write failed".into()));
        }
        if state.mode.as_deref() == Some(mode.code()) {
            return Ok(false);
        }
        let silent = state.mode.is_none() && mode == default;
        if !silent {
            let before = state.mode.as_deref().unwrap_or(default.code());
            let changes = Changes::diff([("mode", before.into(), mode.code().into())]);
            state.audit.push(audit.changes(changes));
        }
        state.mode = Some(mode.code().to_owned());
        state.mode_sets += 1;
        Ok(!silent)
    }
}

#[derive(Debug, Default)]
struct SpendState {
    months: HashMap<Month, MonthSpend>,
    calls: usize,
    fail_reads: bool,
    fail_next_read: bool,
    fail_adds: bool,
    fail_marks: bool,
}

/// A [`ClassifierSpendRepository`] in memory. Every month is empty at first.
#[derive(Debug, Default)]
pub struct InMemoryClassifierSpend(Mutex<SpendState>);

impl InMemoryClassifierSpend {
    pub fn new() -> InMemoryClassifierSpend {
        InMemoryClassifierSpend::default()
    }

    /// Makes every `spend` fail.
    pub fn fail_reads(&self) {
        self.0.lock().unwrap().fail_reads = true;
    }

    /// Makes the next `spend` fail, once.
    pub fn fail_next_read(&self) {
        self.0.lock().unwrap().fail_next_read = true;
    }

    /// Makes every `add` fail.
    pub fn fail_adds(&self) {
        self.0.lock().unwrap().fail_adds = true;
    }

    /// Makes every `mark` fail.
    pub fn fail_marks(&self) {
        self.0.lock().unwrap().fail_marks = true;
    }

    /// Seeds a month.
    pub fn set(&self, month: Month, spend: MonthSpend) {
        self.0.lock().unwrap().months.insert(month, spend);
    }

    /// A month's spend, without counting as a call.
    pub fn get(&self, month: Month) -> MonthSpend {
        self.0
            .lock()
            .unwrap()
            .months
            .get(&month)
            .cloned()
            .unwrap_or_default()
    }

    /// How many times any method was called, failed ones included.
    pub fn calls(&self) -> usize {
        self.0.lock().unwrap().calls
    }
}

#[async_trait]
impl ClassifierSpendRepository for InMemoryClassifierSpend {
    async fn spend(&self, month: Month) -> Result<MonthSpend, RepositoryError> {
        let mut state = self.0.lock().unwrap();
        state.calls += 1;
        if state.fail_reads || std::mem::take(&mut state.fail_next_read) {
            return Err(RepositoryError("spend read failed".into()));
        }
        Ok(state.months.get(&month).cloned().unwrap_or_default())
    }

    async fn add(
        &self,
        month: Month,
        cost: Cost,
        _at: DateTime<Utc>,
    ) -> Result<MonthSpend, RepositoryError> {
        let mut state = self.0.lock().unwrap();
        state.calls += 1;
        if state.fail_adds {
            return Err(RepositoryError("spend add failed".into()));
        }
        let entry = state.months.entry(month).or_default();
        entry.spent = entry.spent.saturating_add(cost);
        Ok(entry.clone())
    }

    async fn mark(
        &self,
        month: Month,
        alert: BudgetAlert,
        at: DateTime<Utc>,
    ) -> Result<bool, RepositoryError> {
        let mut state = self.0.lock().unwrap();
        state.calls += 1;
        if state.fail_marks {
            return Err(RepositoryError("spend mark failed".into()));
        }
        let entry = state.months.entry(month).or_default();
        let slot = match alert {
            BudgetAlert::Warning => &mut entry.warned_at,
            BudgetAlert::Reached => &mut entry.reached_at,
        };
        if slot.is_some() {
            return Ok(false);
        }
        *slot = Some(at);
        Ok(true)
    }
}

/// A [`TrustedSenderRepository`] in memory: stored rows in insertion
/// order. Like the SQLite adapter, `list` skips a row that does not parse.
#[derive(Debug, Default)]
pub struct InMemoryTrustedSenders(Mutex<TrustedSendersState>);

#[derive(Debug, Default)]
struct TrustedSendersState {
    rows: Vec<(String, DateTime<Utc>)>,
    audit: Vec<AuditEntry>,
}

impl InMemoryTrustedSenders {
    pub fn new() -> InMemoryTrustedSenders {
        InMemoryTrustedSenders::default()
    }

    /// The audit entries of the writes that went through, oldest first.
    pub fn audit_entries(&self) -> Vec<AuditEntry> {
        self.0.lock().unwrap().audit.clone()
    }

    /// Stores `raw` as is, without parsing it: a row an older version
    /// of the parser accepted. Test only.
    pub fn insert_raw(&self, raw: &str, at: DateTime<Utc>) {
        self.0.lock().unwrap().rows.push((raw.to_owned(), at));
    }
}

#[async_trait]
impl TrustedSenderRepository for InMemoryTrustedSenders {
    async fn list(&self) -> Result<Vec<StoredPattern>, RepositoryError> {
        Ok(self
            .0
            .lock()
            .unwrap()
            .rows
            .iter()
            .filter_map(|(raw, at)| {
                Some(StoredPattern {
                    pattern: TrustedPattern::parse(raw).ok()?,
                    created_at: *at,
                })
            })
            .collect())
    }

    async fn insert(
        &self,
        pattern: &TrustedPattern,
        at: DateTime<Utc>,
        audit: &AuditEntry,
    ) -> Result<(), TrustedSenderWriteError> {
        let mut state = self.0.lock().unwrap();
        if state.rows.iter().any(|(raw, _)| raw == pattern.as_str()) {
            return Err(TrustedSenderWriteError::Exists);
        }
        state.rows.push((pattern.as_str().to_owned(), at));
        state.audit.push(audit.clone());
        Ok(())
    }

    async fn delete(&self, pattern: &str, audit: &AuditEntry) -> Result<bool, RepositoryError> {
        let mut state = self.0.lock().unwrap();
        let before = state.rows.len();
        state.rows.retain(|(raw, _)| raw != pattern);
        let deleted = state.rows.len() != before;
        if deleted {
            state.audit.push(audit.clone());
        }
        Ok(deleted)
    }
}

/// The `exclude` argument of one `is_known` call.
pub type KnownExclude = Option<(AccountId, ProviderMailId)>;

/// A [`KnownSenders`] over a fixed list of addresses. It records the
/// `exclude` of each call.
#[derive(Debug, Default)]
pub struct InMemoryKnownSenders {
    known: Vec<EmailAddress>,
    excludes: Mutex<Vec<KnownExclude>>,
}

impl InMemoryKnownSenders {
    /// Panics on an invalid address: test data only.
    pub fn with(addresses: &[&str]) -> InMemoryKnownSenders {
        InMemoryKnownSenders {
            known: addresses
                .iter()
                .map(|a| EmailAddress::parse(a).unwrap())
                .collect(),
            excludes: Mutex::default(),
        }
    }

    /// The `exclude` received by each call, in order.
    pub fn excludes(&self) -> Vec<KnownExclude> {
        self.excludes.lock().unwrap().clone()
    }
}

#[async_trait]
impl KnownSenders for InMemoryKnownSenders {
    async fn is_known(
        &self,
        sender: &EmailAddress,
        exclude: Option<(AccountId, &ProviderMailId)>,
    ) -> Result<bool, RepositoryError> {
        self.excludes
            .lock()
            .unwrap()
            .push(exclude.map(|(account, id)| (account, id.clone())));
        Ok(self.known.contains(sender))
    }
}

#[derive(Debug, Default)]
struct TagsState {
    /// Tags with their position.
    tags: Vec<(i64, Tag)>,
    /// Mails per category; `None` is uncategorized.
    mails: HashMap<Option<TagKey>, u64>,
    fail_writes: bool,
    /// Inserts still to refuse with `KeyTaken`.
    key_taken_inserts: u32,
    /// The audit entries received, completed as the SQLite adapter does.
    audit: Vec<AuditEntry>,
}

/// A [`TagRepository`] in memory, with the semantics of the SQLite one:
/// names clash case-insensitively (a tag without a name never clashes),
/// and deleting a tag re-files its mails.
#[derive(Debug, Default)]
pub struct InMemoryTags(Mutex<TagsState>);

impl InMemoryTags {
    /// No tag.
    pub fn new() -> InMemoryTags {
        InMemoryTags::default()
    }

    /// The default tags, at positions 1 to 8.
    pub fn with_defaults() -> InMemoryTags {
        let tags = default_tags()
            .into_iter()
            .zip(1..)
            .map(|(tag, position)| (position, tag))
            .collect();
        InMemoryTags(Mutex::new(TagsState {
            tags,
            ..TagsState::default()
        }))
    }

    /// Files `n` more mails under `key`.
    pub fn add_mails(&self, key: &TagKey, n: u64) {
        let mut state = self.0.lock().unwrap();
        *state.mails.entry(Some(key.clone())).or_default() += n;
    }

    /// The mails filed under `key`; `None` counts the uncategorized ones.
    pub fn mails_of(&self, key: Option<&TagKey>) -> u64 {
        let state = self.0.lock().unwrap();
        state.mails.get(&key.cloned()).copied().unwrap_or(0)
    }

    /// The audit entries of the writes that went through, oldest first.
    pub fn audit_entries(&self) -> Vec<AuditEntry> {
        self.0.lock().unwrap().audit.clone()
    }

    /// Makes every write fail (or work again).
    pub fn fail_writes(&self, fail: bool) {
        self.0.lock().unwrap().fail_writes = fail;
    }

    /// Makes the next insert answer `KeyTaken`, as when a concurrent
    /// create took the key first.
    pub fn fail_next_insert_with_key_taken(&self) {
        self.0.lock().unwrap().key_taken_inserts += 1;
    }
}

fn name_clash(tags: &[(i64, Tag)], tag: &Tag) -> bool {
    let Some(name) = &tag.name else { return false };
    tags.iter().any(|(_, other)| {
        other.key != tag.key && other.name.as_ref().is_some_and(|n| n.same_as(name))
    })
}

#[async_trait]
impl TagRepository for InMemoryTags {
    async fn list(&self) -> Result<Vec<Tag>, RepositoryError> {
        let mut tags = self.0.lock().unwrap().tags.clone();
        tags.sort_by_key(|(position, _)| *position);
        Ok(tags.into_iter().map(|(_, tag)| tag).collect())
    }

    async fn find(&self, key: &TagKey) -> Result<Option<Tag>, RepositoryError> {
        let state = self.0.lock().unwrap();
        Ok(state
            .tags
            .iter()
            .find(|(_, t)| &t.key == key)
            .map(|(_, t)| t.clone()))
    }

    async fn insert(
        &self,
        tag: &Tag,
        _at: DateTime<Utc>,
        audit: &AuditEntry,
    ) -> Result<(), TagWriteError> {
        let mut state = self.0.lock().unwrap();
        if state.fail_writes {
            return Err(failure("tags write failed").into());
        }
        if state.key_taken_inserts > 0 {
            state.key_taken_inserts -= 1;
            return Err(TagWriteError::KeyTaken);
        }
        if state.tags.iter().any(|(_, t)| t.key == tag.key) {
            return Err(TagWriteError::KeyTaken);
        }
        if name_clash(&state.tags, tag) {
            return Err(TagWriteError::NameTaken);
        }
        let position = state.tags.iter().map(|(p, _)| *p).max().unwrap_or(0) + 1;
        state.tags.push((position, tag.clone()));
        state.audit.push(audit.clone());
        Ok(())
    }

    async fn update(&self, tag: &Tag, audit: AuditEntry) -> Result<TagUpdate, TagWriteError> {
        let mut state = self.0.lock().unwrap();
        if state.fail_writes {
            return Err(failure("tags write failed").into());
        }
        if name_clash(&state.tags, tag) {
            return Err(TagWriteError::NameTaken);
        }
        let Some((_, stored)) = state.tags.iter().find(|(_, t)| t.key == tag.key) else {
            return Ok(TagUpdate::NotFound);
        };
        let text = |value: Option<&str>| AuditValue::from(value);
        let changes = Changes::diff([
            (
                "name",
                text(stored.name.as_ref().map(TagName::as_str)),
                text(tag.name.as_ref().map(TagName::as_str)),
            ),
            (
                "description",
                text(stored.description.as_ref().map(TagDescription::as_str)),
                text(tag.description.as_ref().map(TagDescription::as_str)),
            ),
            (
                "color",
                text(Some(stored.color.as_str())),
                text(Some(tag.color.as_str())),
            ),
        ]);
        if changes.is_empty() {
            return Ok(TagUpdate::Unchanged);
        }
        state.audit.push(audit.changes(changes));
        if let Some((_, stored)) = state.tags.iter_mut().find(|(_, t)| t.key == tag.key) {
            *stored = tag.clone();
        }
        Ok(TagUpdate::Updated)
    }

    async fn delete(
        &self,
        key: &TagKey,
        move_to: Option<&TagKey>,
        audit: AuditEntry,
    ) -> Result<TagDeleted, RepositoryError> {
        let mut state = self.0.lock().unwrap();
        if state.fail_writes {
            return Err(failure("tags write failed"));
        }
        let Some(index) = state.tags.iter().position(|(_, t)| &t.key == key) else {
            return Ok(TagDeleted::NotFound);
        };
        if let Some(target) = move_to
            && !state.tags.iter().any(|(_, t)| &t.key == target)
        {
            return Ok(TagDeleted::MoveToMissing);
        }
        let (_, removed) = state.tags.remove(index);
        let audit = match &removed.name {
            Some(name) => audit.resource_label(name.as_str()),
            None => audit,
        };
        let moved = state.mails.remove(&Some(key.clone())).unwrap_or(0);
        *state.mails.entry(move_to.cloned()).or_default() += moved;
        // The fake has no mails table: the count is the one it tracks.
        let details = Details::new()
            .with("move_to", move_to.map(TagKey::as_str))
            .with("mails_refiled", moved);
        state.audit.push(audit.details(details));
        Ok(TagDeleted::Deleted)
    }

    async fn seed_if_empty(
        &self,
        tags: &[Tag],
        _at: DateTime<Utc>,
    ) -> Result<bool, RepositoryError> {
        let mut state = self.0.lock().unwrap();
        if state.fail_writes {
            return Err(failure("tags write failed"));
        }
        if !state.tags.is_empty() {
            return Ok(false);
        }
        state.tags = tags.iter().cloned().zip(1..).map(|(t, p)| (p, t)).collect();
        Ok(true)
    }

    async fn mail_counts(&self) -> Result<HashMap<TagKey, u64>, RepositoryError> {
        let state = self.0.lock().unwrap();
        Ok(state
            .tags
            .iter()
            .filter_map(|(_, t)| {
                let n = state.mails.get(&Some(t.key.clone())).copied().unwrap_or(0);
                (n > 0).then(|| (t.key.clone(), n))
            })
            .collect())
    }
}

type ClassifierResult = Result<ClassifierOutcome, ClassifierError>;

/// A [`Classifier`] that returns the results it was given, oldest first,
/// and records every request. With nothing left to return it fails with
/// [`ClassifierError::Failed`], so a test that calls it once too often
/// fails on its assertions.
#[derive(Debug, Default)]
pub struct ScriptedClassifier {
    results: Mutex<VecDeque<ClassifierResult>>,
    requests: Mutex<Vec<ClassifyRequest>>,
    usage: Mutex<Option<ports::SubscriptionUsage>>,
}

impl ScriptedClassifier {
    pub fn new() -> ScriptedClassifier {
        ScriptedClassifier::default()
    }

    /// Queues the result of a later call.
    pub fn push(&self, result: ClassifierResult) {
        self.results.lock().unwrap().push_back(result);
    }

    /// What every later `subscription_usage` returns.
    pub fn set_usage(&self, usage: ports::SubscriptionUsage) {
        *self.usage.lock().unwrap() = Some(usage);
    }

    /// The requests received so far, in order.
    pub fn requests(&self) -> Vec<ClassifyRequest> {
        self.requests.lock().unwrap().clone()
    }
}

#[async_trait]
impl Classifier for ScriptedClassifier {
    async fn classify(&self, request: &ClassifyRequest) -> ClassifierResult {
        self.requests.lock().unwrap().push(request.clone());
        self.results.lock().unwrap().pop_front().unwrap_or_else(|| {
            Err(ClassifierError::Failed {
                detail: "no scripted result".to_owned(),
            })
        })
    }

    fn subscription_usage(&self) -> Option<ports::SubscriptionUsage> {
        self.usage.lock().unwrap().clone()
    }
}

#[cfg(test)]
mod tests {
    use chrono::TimeZone;
    use domain::{Color, NoAnswer, Tag, TagDescription, TagName};
    use ports::{Billing, MailToClassify, Usage};

    use super::*;

    fn fetched(id: &str, hour: u32, location: Location) -> ports::FetchedMail {
        ports::FetchedMail {
            meta: domain::MailMeta {
                account: AccountId::new(1),
                provider_id: ProviderMailId::new(id).unwrap(),
                thread: None,
                received_at: Utc.with_ymd_and_hms(2026, 1, 2, hour, 0, 0).unwrap(),
                sender: Some(EmailAddress::parse("alice@example.com").unwrap()),
                sender_name: None,
                recipients: vec![],
                subject: "Invented subject".to_owned(),
                dmarc_passed: true,
                is_read: None,
                locked: false,
                location,
            },
            message_key: None,
            body: "Invented body.".to_owned(),
            tag: None,
            has_unsubscribe: false,
        }
    }

    fn since() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap()
    }

    #[tokio::test]
    async fn fake_mail_move_updates_the_location_and_records_the_call() {
        use ports::MailProvider;
        let fake = FakeMailProvider::new();
        fake.insert(fetched("m1", 1, Location::Inbox));
        let id = ProviderMailId::new("m1").unwrap();
        let after = fake
            .move_to(&id, &Location::Inbox, &domain::Move::Junk)
            .await
            .unwrap();
        assert_eq!(after, id);
        assert_eq!(fake.mail("m1").unwrap().meta.location, Location::Junk);
        assert_eq!(fake.calls(), vec!["move_to m1 Inbox Junk".to_owned()]);
    }

    #[tokio::test]
    async fn fake_mail_list_cuts_at_the_limit_newest_first() {
        use ports::{ListScope, MailProvider};
        let fake = FakeMailProvider::new();
        fake.insert(fetched("old", 1, Location::Inbox));
        fake.insert(fetched("new", 2, Location::Inbox));
        fake.insert(fetched("junk", 3, Location::Junk));
        let listing = fake.list(ListScope::Inbox, since(), 1).await.unwrap();
        assert!(!listing.complete);
        assert_eq!(listing.items.len(), 1);
        assert_eq!(listing.items[0].id.as_str(), "new");
        let all = fake.list(ListScope::Inbox, since(), 5).await.unwrap();
        assert!(all.complete);
        assert_eq!(all.items.len(), 2);
    }

    #[tokio::test]
    async fn fake_mail_fail_next_fails_only_the_next_call() {
        use ports::{MailProvider, MailProviderError};
        let fake = FakeMailProvider::new();
        fake.insert(fetched("m1", 1, Location::Inbox));
        fake.fail_next(MailProviderError::NotFound);
        let id = ProviderMailId::new("m1").unwrap();
        assert_eq!(
            fake.fetch(&id).await.unwrap_err(),
            MailProviderError::NotFound
        );
        assert!(fake.fetch(&id).await.is_ok());
    }

    #[tokio::test]
    async fn fake_inventory_lists_every_mail_and_follows_the_cut() {
        use ports::MailProvider as _;
        let fake = FakeMailProvider::new();
        fake.insert(fetched("m1", 1, Location::Inbox));
        fake.insert(fetched("m2", 2, Location::Trash));

        let full = fake.inventory(10).await.unwrap();
        let found: Vec<(&str, Option<Location>, Option<bool>)> = full
            .mails
            .iter()
            .map(|m| (m.provider_id.as_str(), m.location.clone(), m.is_read))
            .collect();
        assert_eq!(
            found,
            [
                ("m1", Some(Location::Inbox), Some(false)),
                ("m2", Some(Location::Trash), Some(false))
            ]
        );
        assert!(full.complete.present && full.complete.locations && full.complete.read);

        let cut = domain::InventoryComplete {
            present: false,
            locations: true,
            read: false,
        };
        fake.cut_inventory(cut);
        assert_eq!(fake.inventory(10).await.unwrap().complete, cut);
        assert_eq!(fake.inventory(10).await.unwrap().complete, cut);
        assert_eq!(
            fake.calls(),
            ["inventory 10", "inventory 10", "inventory 10"]
        );
    }

    /// Forwards every `MailProvider` method to the fake but `set_tag_many`,
    /// so the trait default runs.
    struct LoopOnly<'a>(&'a FakeMailProvider);

    #[async_trait]
    impl ports::MailProvider for LoopOnly<'_> {
        async fn list(
            &self,
            scope: ports::ListScope,
            since: DateTime<Utc>,
            limit: usize,
        ) -> Result<ports::Listing, ports::MailProviderError> {
            self.0.list(scope, since, limit).await
        }
        async fn fetch(
            &self,
            id: &ProviderMailId,
        ) -> Result<ports::FetchedMail, ports::MailProviderError> {
            self.0.fetch(id).await
        }
        async fn fetch_html(
            &self,
            id: &ProviderMailId,
        ) -> Result<Option<ports::MailHtml>, ports::MailProviderError> {
            self.0.fetch_html(id).await
        }
        async fn attachments(
            &self,
            id: &ProviderMailId,
        ) -> Result<ports::ListedAttachments, ports::MailProviderError> {
            self.0.attachments(id).await
        }
        async fn attachment(
            &self,
            id: &ProviderMailId,
            attachment: &domain::AttachmentId,
            max: usize,
        ) -> Result<ports::AttachmentContent, ports::MailProviderError> {
            self.0.attachment(id, attachment, max).await
        }
        async fn locate(
            &self,
            id: &ProviderMailId,
            key: Option<&domain::MessageKey>,
        ) -> Result<domain::Located, ports::MailProviderError> {
            self.0.locate(id, key).await
        }
        async fn move_to(
            &self,
            id: &ProviderMailId,
            from: &Location,
            to: &domain::Move,
        ) -> Result<ProviderMailId, ports::MailProviderError> {
            self.0.move_to(id, from, to).await
        }
        async fn set_tag(
            &self,
            id: &ProviderMailId,
            tag: Option<&TagKey>,
        ) -> Result<(), ports::MailProviderError> {
            self.0.set_tag(id, tag).await
        }
        async fn set_locked(
            &self,
            id: &ProviderMailId,
            locked: bool,
        ) -> Result<ports::LockWritten, ports::MailProviderError> {
            self.0.set_locked(id, locked).await
        }
        async fn set_read(
            &self,
            id: &ProviderMailId,
            read: bool,
        ) -> Result<(), ports::MailProviderError> {
            self.0.set_read(id, read).await
        }
        async fn tagged(&self, keys: &[TagKey]) -> Result<ports::Tagged, ports::MailProviderError> {
            self.0.tagged(keys).await
        }
        async fn locked_ids(&self) -> Result<ports::LockedIds, ports::MailProviderError> {
            self.0.locked_ids().await
        }
        async fn inventory(
            &self,
            limit: usize,
        ) -> Result<ports::Inventory, ports::MailProviderError> {
            self.0.inventory(limit).await
        }
        async fn folders(&self) -> Result<Vec<domain::FolderPath>, ports::MailProviderError> {
            self.0.folders().await
        }
    }

    fn pid(id: &str) -> ProviderMailId {
        ProviderMailId::new(id).unwrap()
    }

    fn key(key: &str) -> TagKey {
        TagKey::from_stored(key).unwrap()
    }

    #[tokio::test]
    async fn default_set_tag_many_loops_and_stops_at_the_first_error() {
        use ports::MailProvider;
        let inner = FakeMailProvider::new();
        for (id, hour) in [("m1", 1), ("m2", 2), ("m3", 3)] {
            inner.insert(fetched(id, hour, Location::Inbox));
        }
        inner.fail_on(
            "set_tag m2",
            ports::MailProviderError::Failed { detail: "x".into() },
        );
        let result = LoopOnly(&inner)
            .set_tag_many(&[pid("m1"), pid("m2"), pid("m3")], &key("work"))
            .await;
        assert!(matches!(
            result,
            Err(ports::MailProviderError::Failed { .. })
        ));
        assert_eq!(
            inner.calls(),
            ["set_tag m1 Some(\"work\")", "set_tag m2 Some(\"work\")"]
        );
    }

    #[tokio::test]
    async fn fake_set_tag_many_records_one_call_and_tags_all() {
        use ports::MailProvider;
        let provider = FakeMailProvider::new();
        provider.insert(fetched("m1", 1, Location::Inbox));
        provider.insert(fetched("m2", 2, Location::Inbox));
        provider
            .set_tag_many(&[pid("m1"), pid("m2")], &key("work"))
            .await
            .unwrap();
        assert_eq!(provider.calls(), ["set_tag_many work m1,m2"]);
        assert_eq!(provider.mail("m1").unwrap().tag.as_deref(), Some("work"));
        assert_eq!(provider.mail("m2").unwrap().tag.as_deref(), Some("work"));
    }

    #[tokio::test]
    async fn fake_set_tag_many_unknown_id_changes_nothing() {
        use ports::MailProvider;
        let provider = FakeMailProvider::new();
        provider.insert(fetched("m1", 1, Location::Inbox));
        let result = provider
            .set_tag_many(&[pid("m1"), pid("zz")], &key("work"))
            .await;
        assert_eq!(result, Err(ports::MailProviderError::NotFound));
        assert_eq!(provider.mail("m1").unwrap().tag, None);
    }

    #[tokio::test]
    async fn fake_set_tag_many_empty_ids_is_a_no_op() {
        use ports::MailProvider;
        let provider = FakeMailProvider::new();
        provider.set_tag_many(&[], &key("work")).await.unwrap();
        assert!(provider.calls().is_empty());
    }

    #[tokio::test]
    async fn fake_set_tag_many_honors_fail_on() {
        use ports::MailProvider;
        let provider = FakeMailProvider::new();
        provider.insert(fetched("m1", 1, Location::Inbox));
        provider.fail_on("set_tag_many", ports::MailProviderError::NotFound);
        let result = provider.set_tag_many(&[pid("m1")], &key("work")).await;
        assert_eq!(result, Err(ports::MailProviderError::NotFound));
        assert_eq!(provider.mail("m1").unwrap().tag, None);
    }

    #[tokio::test]
    async fn fake_mail_writes_update_the_state() {
        use ports::MailProvider;
        let fake = FakeMailProvider::new();
        fake.list_every_tag();
        fake.insert(fetched(
            "m1",
            1,
            Location::Folder(domain::FolderPath::parse("B/A").unwrap()),
        ));
        fake.insert(fetched("m2", 2, Location::Inbox));
        let id = ProviderMailId::new("m1").unwrap();
        let key = TagKey::from_stored("work").unwrap();
        fake.set_tag(&id, Some(&key)).await.unwrap();
        fake.set_locked(&id, true).await.unwrap();
        fake.set_read(&id, true).await.unwrap();
        let m = fake.mail("m1").unwrap();
        assert_eq!(m.tag.as_deref(), Some("work"));
        assert!(m.meta.locked);
        assert_eq!(m.meta.is_read, Some(true));
        assert_eq!(
            fake.tagged(&[]).await.unwrap(),
            ports::Tagged {
                keys: vec![("work".to_owned(), HashSet::from([id.clone()]))],
                complete: true
            }
        );
        fake.add_tag("m1", "news");
        assert_eq!(fake.tags("m1"), ["news", "work"]);
        assert_eq!(
            fake.tagged(&[]).await.unwrap().keys,
            vec![
                ("work".to_owned(), HashSet::from([id.clone()])),
                ("news".to_owned(), HashSet::from([id.clone()])),
            ]
        );
        fake.add_tag("m1", "Work");
        assert_eq!(
            fake.tagged(&[]).await.unwrap().keys.len(),
            3,
            "keys differing in case are two sets"
        );
        fake.set_tag(&id, Some(&key)).await.unwrap();
        assert_eq!(fake.tags("m1"), ["work"]);
        fake.cut_tagged();
        let cut = fake.tagged(&[]).await.unwrap();
        assert_eq!(
            cut.keys,
            vec![("work".to_owned(), HashSet::from([id.clone()]))]
        );
        assert!(!cut.complete);
        assert_eq!(
            fake.locked_ids().await.unwrap(),
            ports::LockedIds {
                ids: vec![id.clone()],
                complete: true
            }
        );
        fake.cut_locked_ids();
        let cut = fake.locked_ids().await.unwrap();
        assert_eq!(cut.ids, vec![id.clone()]);
        assert!(!cut.complete);
        assert!(
            fake.locked_ids().await.unwrap().complete,
            "the cut is for one call"
        );
        fake.duplicate_locked_ids();
        assert_eq!(
            fake.locked_ids().await.unwrap().ids,
            vec![id.clone(), id.clone()]
        );
        let calls = fake.calls().len();
        fake.set_box_lock("m1", false);
        assert!(!fake.mail("m1").unwrap().meta.locked);
        assert_eq!(fake.calls().len(), calls, "no call recorded");
        assert!(fake.locked_ids().await.unwrap().ids.is_empty());
        assert_eq!(fake.folders().await.unwrap().len(), 1);
        let missing = ProviderMailId::new("zz").unwrap();
        assert_eq!(
            fake.set_read(&missing, true).await.unwrap_err(),
            ports::MailProviderError::NotFound
        );
    }

    #[tokio::test]
    async fn fake_locate_follows_the_box_and_records_the_call() {
        use ports::MailProvider;
        let fake = FakeMailProvider::new();
        fake.insert(fetched("m1", 1, Location::Inbox));
        fake.insert(fetched("m2", 2, Location::Inbox));
        let id = ProviderMailId::new("m1").unwrap();
        assert_eq!(
            fake.locate(&id, None).await.unwrap().location,
            Location::Inbox
        );
        assert_eq!(fake.calls(), vec!["locate m1".to_owned()]);
        fake.set_box_location("m1", Location::Trash);
        fake.set_box_read("m1", true);
        assert_eq!(
            fake.locate(&id, None).await.unwrap().location,
            Location::Trash
        );
        assert_eq!(fake.mail("m1").unwrap().meta.is_read, Some(true));
        fake.fail_on("locate", ports::MailProviderError::NotFound);
        assert!(fake.locate(&id, None).await.is_err());
        fake.remove_from_box("m2");
        assert!(fake.mail("m2").is_none());
        let gone = ProviderMailId::new("m2").unwrap();
        assert_eq!(
            fake.locate(&gone, None).await.unwrap_err(),
            ports::MailProviderError::NotFound
        );
        assert_eq!(fake.calls().len(), 4, "the box helpers record nothing");
    }

    #[tokio::test]
    async fn fake_locate_finds_a_renamed_mail_by_its_key() {
        use ports::MailProvider;
        let fake = FakeMailProvider::new();
        let mut mail = fetched("m1", 1, Location::Inbox);
        let key = domain::MessageKey::new("<a@example.test>").unwrap();
        mail.message_key = Some(key.clone());
        fake.insert(mail);
        fake.add_tag("m1", "work");
        fake.change_id("m1", "m2");

        let old = ProviderMailId::new("m1").unwrap();
        let found = fake.locate(&old, Some(&key)).await.unwrap();
        assert_eq!(found.id.as_str(), "m2");
        assert_eq!(fake.tags("m2"), ["work"]);
        assert_eq!(
            fake.locate(&old, None).await.unwrap_err(),
            ports::MailProviderError::NotFound
        );
    }

    #[tokio::test]
    async fn fake_connector_opens_the_provider_and_records_the_account() {
        use ports::{MailConnector, ProviderCredentials};
        let fake = FakeMailProvider::new();
        fake.insert(fetched("m1", 1, Location::Inbox));
        let connector = FakeMailConnector::new(fake);
        let provider = connector
            .open(
                AccountId::new(7),
                ProviderCredentials::new(ports::Secret::new("r-test".into())),
                std::sync::Arc::new(RecordingSink::new()),
            )
            .await
            .unwrap();
        assert!(
            provider
                .fetch(&ProviderMailId::new("m1").unwrap())
                .await
                .is_ok()
        );
        assert_eq!(connector.opened(), vec![AccountId::new(7)]);
    }

    #[test]
    fn mail_connectors_start_empty_and_return_what_was_added() {
        use crate::mail::{MailConnectorEntry, MailConnectors};
        let empty = MailConnectors::default();
        assert!(empty.get(domain::ProviderKind::Gmail).is_none());
        let with = empty.with(
            domain::ProviderKind::Gmail,
            MailConnectorEntry {
                connector: std::sync::Arc::new(FakeMailConnector::new(FakeMailProvider::new())),
                oauth: None,
                password: None,
            },
        );
        assert!(with.get(domain::ProviderKind::Gmail).is_some());
        assert!(with.get(domain::ProviderKind::Outlook).is_none());
    }

    fn request(language: Language) -> ClassifyRequest {
        ClassifyRequest {
            mail: MailToClassify {
                sender: Some(EmailAddress::parse("alice@example.com").unwrap()),
                sender_name: Some("Alice".to_owned()),
                recipients: vec![],
                received_at: Utc.with_ymd_and_hms(2026, 1, 2, 3, 4, 5).unwrap(),
                subject: "Invented subject".to_owned(),
                has_unsubscribe: false,
                body: "Invented body.".to_owned(),
            },
            tags: vec![Tag {
                key: TagKey::from_stored("work").unwrap(),
                name: Some(TagName::parse("Work").unwrap()),
                description: Some(TagDescription::parse("Invented description.").unwrap()),
                color: Color::default_color(),
            }],
            language,
        }
    }

    fn usage() -> Usage {
        Usage {
            input_tokens: 10,
            output_tokens: 5,
            served_model: None,
            billing: Billing::Api,
            cost: None,
        }
    }

    fn at(minute: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 10, 9, minute, 0).unwrap()
    }

    #[tokio::test]
    async fn in_memory_resync_without_row_is_default() {
        let repo = InMemoryResync::new();
        let a = AccountId::new(1);
        assert_eq!(
            ports::ResyncRepository::get(&*repo, a).await.unwrap(),
            domain::ResyncState::default()
        );
    }

    #[tokio::test]
    async fn in_memory_resync_done_records_the_audit_and_clears_stall() {
        use ports::ResyncRepository;
        let repo = InMemoryResync::new();
        let a = AccountId::new(1);
        repo.start(a, at(1)).await.unwrap();
        repo.label_checkpoint(
            a,
            &domain::LabelCheckpoint {
                blocked: None,
                walked: None,
                failed: None,
                after: None,
                stalled_since: Some(Some(at(2))),
                abandon: Some(domain::LabelAbandon {
                    cause: domain::AbandonCause::Stalled,
                    detail: None,
                }),
            },
        )
        .await
        .unwrap();
        let entry = AuditEntry::new(
            at(3),
            &domain::Actor::system(domain::SystemTask::Sync),
            domain::Resource::Account,
            domain::AuditAction::ClassificationAbandoned,
        );
        repo.done(a, at(1), Some(entry.clone())).await.unwrap();
        assert_eq!(repo.audit(), vec![entry]);
        let state = repo.state(a);
        assert_eq!(state.label_stalled_since, None);
        assert_eq!(state.label_abandoned, None);
    }

    #[tokio::test]
    async fn in_memory_resync_request_start_done_clears_the_request() {
        use ports::ResyncRepository;
        let repo = InMemoryResync::new();
        let a = AccountId::new(1);
        repo.request(a, at(1), true, false).await.unwrap();
        repo.start(a, at(2)).await.unwrap();
        repo.start(a, at(3)).await.unwrap();
        assert_eq!(repo.state(a).started_at, Some(at(2)));
        repo.done(a, at(2), None).await.unwrap();
        assert_eq!(
            repo.state(a),
            domain::ResyncState {
                last_done_at: Some(at(2)),
                ..domain::ResyncState::default()
            }
        );
    }

    #[tokio::test]
    async fn in_memory_resync_sync_request_during_a_run_waits_for_the_next() {
        use ports::ResyncRepository;
        let repo = InMemoryResync::new();
        let a = AccountId::new(1);
        repo.request(a, at(0), false, true).await.unwrap();
        assert!(repo.start(a, at(1)).await.unwrap());
        assert!(!repo.state(a).sync_labels);
        // A plain request during the sync run does not sync the next.
        repo.request(a, at(2), false, false).await.unwrap();
        assert!(repo.start(a, at(3)).await.unwrap());
        repo.done(a, at(1), None).await.unwrap();
        assert!(!repo.state(a).run_sync_labels);
        assert!(!repo.start(a, at(4)).await.unwrap());
        repo.done(a, at(4), None).await.unwrap();
        // A sync requested during a plain run waits for the next one.
        repo.request(a, at(5), false, false).await.unwrap();
        assert!(!repo.start(a, at(6)).await.unwrap());
        repo.request(a, at(7), false, true).await.unwrap();
        assert!(!repo.start(a, at(8)).await.unwrap());
        repo.done(a, at(6), None).await.unwrap();
        assert!(repo.state(a).sync_labels);
        assert!(repo.start(a, at(9)).await.unwrap());
    }

    fn cursor(after: i64) -> domain::LabelCheckpoint {
        domain::LabelCheckpoint {
            after: Some(MailId::new(after)),
            ..domain::LabelCheckpoint::default()
        }
    }

    fn abandon(cause: domain::AbandonCause, detail: Option<&str>) -> domain::LabelAbandon {
        domain::LabelAbandon {
            cause,
            detail: detail.map(str::to_owned),
        }
    }

    #[tokio::test]
    async fn in_memory_resync_checkpoint_writes_while_the_run_goes_on() {
        use ports::ResyncRepository;
        let repo = InMemoryResync::new();
        let a = AccountId::new(1);
        let full = domain::LabelCheckpoint {
            blocked: None,
            walked: None,
            failed: None,
            after: Some(MailId::new(7)),
            stalled_since: Some(Some(at(2))),
            abandon: Some(abandon(domain::AbandonCause::Permanent, Some("401"))),
        };
        // No run: nothing written.
        repo.label_checkpoint(a, &full).await.unwrap();
        assert_eq!(repo.state(a), domain::ResyncState::default());
        repo.start(a, at(1)).await.unwrap();
        repo.label_checkpoint(a, &full).await.unwrap();
        let state = repo.state(a);
        assert_eq!(state.label_after, Some(MailId::new(7)));
        assert_eq!(state.label_stalled_since, Some(at(2)));
        assert_eq!(state.label_abandoned, full.abandon);
        // After done: nothing written again.
        repo.done(a, at(1), None).await.unwrap();
        repo.label_checkpoint(a, &full).await.unwrap();
        assert_eq!(repo.state(a).label_after, None);
        assert_eq!(repo.state(a).label_abandoned, None);
    }

    #[tokio::test]
    async fn in_memory_resync_checkpoint_none_keeps_what_is_stored() {
        use ports::ResyncRepository;
        let repo = InMemoryResync::new();
        let a = AccountId::new(1);
        repo.start(a, at(1)).await.unwrap();
        let full = domain::LabelCheckpoint {
            blocked: None,
            walked: None,
            failed: None,
            after: Some(MailId::new(7)),
            stalled_since: Some(Some(at(2))),
            abandon: Some(abandon(domain::AbandonCause::Permanent, None)),
        };
        repo.label_checkpoint(a, &full).await.unwrap();
        let before = repo.state(a);
        repo.label_checkpoint(a, &domain::LabelCheckpoint::default())
            .await
            .unwrap();
        assert_eq!(repo.state(a), before);
        let clear = domain::LabelCheckpoint {
            stalled_since: Some(None),
            ..domain::LabelCheckpoint::default()
        };
        repo.label_checkpoint(a, &clear).await.unwrap();
        let state = repo.state(a);
        assert_eq!(state.label_stalled_since, None);
        assert_eq!(state.label_after, Some(MailId::new(7)));
        assert_eq!(state.label_abandoned, full.abandon);
    }

    #[tokio::test]
    async fn in_memory_resync_checkpoint_never_replaces_an_abandon() {
        use ports::ResyncRepository;
        let repo = InMemoryResync::new();
        let a = AccountId::new(1);
        repo.start(a, at(1)).await.unwrap();
        let first = abandon(domain::AbandonCause::Permanent, Some("401"));
        let second = abandon(domain::AbandonCause::Stalled, None);
        for abandon in [&first, &second] {
            let checkpoint = domain::LabelCheckpoint {
                abandon: Some(abandon.clone()),
                ..domain::LabelCheckpoint::default()
            };
            repo.label_checkpoint(a, &checkpoint).await.unwrap();
        }
        assert_eq!(repo.state(a).label_abandoned, Some(first));
    }

    #[tokio::test]
    async fn in_memory_resync_counts_checkpoints_and_fails_the_next_once() {
        use ports::ResyncRepository;
        let repo = InMemoryResync::new();
        let a = AccountId::new(1);
        repo.start(a, at(1)).await.unwrap();
        repo.label_checkpoint(a, &cursor(1)).await.unwrap();
        repo.label_checkpoint(a, &cursor(2)).await.unwrap();
        assert_eq!(repo.checkpoints(), 2);
        repo.fail_next_checkpoint(RepositoryError("boom".into()));
        assert!(repo.label_checkpoint(a, &cursor(3)).await.is_err());
        assert_eq!(repo.state(a).label_after, Some(MailId::new(2)));
        assert_eq!(repo.checkpoints(), 2);
        repo.label_checkpoint(a, &cursor(3)).await.unwrap();
        assert_eq!(repo.state(a).label_after, Some(MailId::new(3)));
        assert_eq!(repo.checkpoints(), 3);
    }

    #[tokio::test]
    async fn in_memory_resync_label_progress_follows_the_run() {
        use ports::ResyncRepository;
        let repo = InMemoryResync::new();
        let a = AccountId::new(1);
        repo.label_checkpoint(a, &cursor(3)).await.unwrap();
        assert_eq!(repo.state(a).label_after, None);
        repo.start(a, at(1)).await.unwrap();
        repo.label_checkpoint(a, &cursor(3)).await.unwrap();
        repo.start(a, at(2)).await.unwrap();
        assert_eq!(repo.state(a).label_after, Some(MailId::new(3)));
        repo.done(a, at(1), None).await.unwrap();
        assert_eq!(repo.state(a).label_after, None);
        // A new run starts without the cursor of a run left unfinished.
        repo.set(
            a,
            domain::ResyncState {
                label_after: Some(MailId::new(3)),
                ..domain::ResyncState::default()
            },
        );
        repo.start(a, at(3)).await.unwrap();
        assert_eq!(repo.state(a).label_after, None);
    }

    #[tokio::test]
    async fn in_memory_resync_start_clears_the_label_progress_of_an_unfinished_run() {
        use ports::ResyncRepository;
        let repo = InMemoryResync::new();
        let a = AccountId::new(1);
        // Left by a run that did not end: no `started_at`.
        repo.set(
            a,
            domain::ResyncState {
                label_after: Some(MailId::new(3)),
                label_stalled_since: Some(at(1)),
                label_abandoned: Some(abandon(domain::AbandonCause::Stalled, None)),
                ..domain::ResyncState::default()
            },
        );
        repo.start(a, at(2)).await.unwrap();
        let state = repo.state(a);
        assert_eq!(state.started_at, Some(at(2)));
        assert_eq!(state.label_after, None);
        assert_eq!(state.label_stalled_since, None);
        assert_eq!(state.label_abandoned, None);
        // Starting again, the run being on, keeps what it stored.
        repo.label_checkpoint(a, &cursor(5)).await.unwrap();
        repo.start(a, at(3)).await.unwrap();
        assert_eq!(repo.state(a).label_after, Some(MailId::new(5)));
    }

    #[tokio::test]
    async fn in_memory_resync_checkpoint_writes_nothing_without_a_started_run() {
        use ports::ResyncRepository;
        let repo = InMemoryResync::new();
        let a = AccountId::new(1);
        let checkpoint = domain::LabelCheckpoint {
            blocked: None,
            walked: None,
            failed: None,
            after: Some(MailId::new(3)),
            stalled_since: Some(Some(at(1))),
            abandon: Some(abandon(domain::AbandonCause::Permanent, None)),
        };
        repo.label_checkpoint(a, &checkpoint).await.unwrap();
        assert_eq!(repo.state(a), domain::ResyncState::default());
    }

    #[tokio::test]
    async fn in_memory_resync_failure_mark_is_written_replaced_kept_and_cleared() {
        use ports::ResyncRepository;
        let repo = InMemoryResync::new();
        let a = AccountId::new(1);
        let failed = |ids: Option<Vec<i64>>| domain::LabelCheckpoint {
            failed: ids.map(|v| v.into_iter().map(MailId::new).collect()),
            ..domain::LabelCheckpoint::default()
        };
        let ids = |v: &[i64]| v.iter().copied().map(MailId::new).collect::<Vec<_>>();
        // No run in progress: nothing is stored.
        repo.label_checkpoint(a, &failed(Some(vec![5])))
            .await
            .unwrap();
        assert_eq!(repo.state(a).label_failed, ids(&[]));
        repo.start(a, at(1)).await.unwrap();
        repo.label_checkpoint(a, &failed(Some(vec![5, 9])))
            .await
            .unwrap();
        assert_eq!(repo.state(a).label_failed, ids(&[5, 9]));
        // `None` keeps it.
        repo.label_checkpoint(a, &failed(None)).await.unwrap();
        assert_eq!(repo.state(a).label_failed, ids(&[5, 9]));
        // `Some` replaces it.
        repo.label_checkpoint(a, &failed(Some(vec![7])))
            .await
            .unwrap();
        assert_eq!(repo.state(a).label_failed, ids(&[7]));
        // A run that resumes keeps it.
        repo.start(a, at(2)).await.unwrap();
        assert_eq!(repo.state(a).label_failed, ids(&[7]));
        // `Some(vec![])` clears it.
        repo.label_checkpoint(a, &failed(Some(vec![])))
            .await
            .unwrap();
        assert_eq!(repo.state(a).label_failed, ids(&[]));
        // The end of the run clears it.
        repo.label_checkpoint(a, &failed(Some(vec![4])))
            .await
            .unwrap();
        repo.done(a, at(1), None).await.unwrap();
        assert_eq!(repo.state(a).label_failed, ids(&[]));
        // A new run after a stale set starts empty.
        repo.start(a, at(3)).await.unwrap();
        repo.label_checkpoint(a, &failed(Some(vec![6])))
            .await
            .unwrap();
        repo.done(a, at(3), None).await.unwrap();
        repo.start(a, at(4)).await.unwrap();
        assert_eq!(repo.state(a).label_failed, ids(&[]));
    }

    #[tokio::test]
    async fn in_memory_resync_checkpoint_none_keeps_the_cursor_and_the_stall() {
        use ports::ResyncRepository;
        let repo = InMemoryResync::new();
        let a = AccountId::new(1);
        repo.start(a, at(1)).await.unwrap();
        let first = domain::LabelCheckpoint {
            blocked: None,
            walked: None,
            failed: None,
            after: Some(MailId::new(3)),
            stalled_since: Some(Some(at(1))),
            abandon: None,
        };
        repo.label_checkpoint(a, &first).await.unwrap();
        repo.label_checkpoint(a, &domain::LabelCheckpoint::default())
            .await
            .unwrap();
        let state = repo.state(a);
        assert_eq!(state.label_after, Some(MailId::new(3)));
        assert_eq!(state.label_stalled_since, Some(at(1)));
    }

    #[tokio::test]
    async fn in_memory_resync_checkpoint_some_none_clears_the_stall() {
        use ports::ResyncRepository;
        let repo = InMemoryResync::new();
        let a = AccountId::new(1);
        repo.start(a, at(1)).await.unwrap();
        let stalled = domain::LabelCheckpoint {
            stalled_since: Some(Some(at(1))),
            ..domain::LabelCheckpoint::default()
        };
        repo.label_checkpoint(a, &stalled).await.unwrap();
        assert_eq!(repo.state(a).label_stalled_since, Some(at(1)));
        let cleared = domain::LabelCheckpoint {
            stalled_since: Some(None),
            ..domain::LabelCheckpoint::default()
        };
        repo.label_checkpoint(a, &cleared).await.unwrap();
        assert_eq!(repo.state(a).label_stalled_since, None);
    }

    #[tokio::test]
    async fn in_memory_resync_done_keeps_a_request_made_during_the_run() {
        use ports::ResyncRepository;
        let repo = InMemoryResync::new();
        let a = AccountId::new(1);
        repo.start(a, at(1)).await.unwrap();
        repo.request(a, at(2), true, false).await.unwrap();
        repo.done(a, at(1), None).await.unwrap();
        assert_eq!(
            repo.state(a),
            domain::ResyncState {
                requested_at: Some(at(2)),
                classify: true,
                last_done_at: Some(at(1)),
                ..domain::ResyncState::default()
            }
        );
    }

    #[tokio::test]
    async fn in_memory_resync_done_clears_a_request_made_at_the_start() {
        use ports::ResyncRepository;
        let repo = InMemoryResync::new();
        let a = AccountId::new(1);
        repo.request(a, at(1), true, false).await.unwrap();
        repo.start(a, at(1)).await.unwrap();
        repo.done(a, at(1), None).await.unwrap();
        assert_eq!(repo.state(a).requested_at, None);
        assert_eq!(repo.state(a).last_done_at, Some(at(1)));
    }

    #[tokio::test]
    async fn in_memory_resync_request_keeps_classify_true() {
        use ports::ResyncRepository;
        let repo = InMemoryResync::new();
        let a = AccountId::new(1);
        repo.request(a, at(1), true, false).await.unwrap();
        repo.request(a, at(2), false, false).await.unwrap();
        assert!(repo.state(a).classify);
        assert_eq!(repo.state(a).requested_at, Some(at(2)));
    }

    fn new_mail(id: &str) -> ports::NewMail {
        let f = fetched(id, 1, Location::Inbox);
        ports::NewMail {
            meta: f.meta,
            message_key: None,
            body: f.body,
            source: Location::Inbox,
            category: None,
            classification: None,
            classified_at: None,
            usage: None,
            ai_outcome: domain::AiOutcome::NotAsked,
            ai_tried_at: None,
            action: None,
            action_status: None,
            action_origin: domain::ActionOrigin::ClaudeDecision,
        }
    }

    async fn store(mails: &InMemoryMails, mail: ports::NewMail) -> MailId {
        match mails.insert(mail, None).await.unwrap() {
            ports::Inserted::Stored(id) => id,
            other => panic!("not stored: {other:?}"),
        }
    }

    #[tokio::test]
    async fn in_memory_ids_follow_a_changed_id() {
        let mails = InMemoryMails::new();
        let account = AccountId::new(1);
        let id = store(&mails, new_mail("m1")).await;
        mails.edit(id, |_, now| now.provider_id = pid("m2"));

        let known = mails.known(account, &[pid("m1"), pid("m2")]).await.unwrap();
        assert_eq!(known, HashSet::from([pid("m2")]));
        assert!(mails.exists(account, &pid("m2")).await.unwrap());
        assert!(!mails.exists(account, &pid("m1")).await.unwrap());
        assert_eq!(
            mails.insert(new_mail("m2"), None).await.unwrap(),
            Inserted::AlreadyKnown
        );
        store(&mails, new_mail("m1")).await;
    }

    #[tokio::test]
    async fn in_memory_pending_follows_the_current_row() {
        let mails = InMemoryMails::new();
        let id = store(
            &mails,
            ports::NewMail {
                category: Some(domain::Category::Tag(key("work"))),
                action: Some(domain::PlannedAction::Archive),
                action_status: Some(domain::ActionStatus::Pending),
                action_origin: domain::ActionOrigin::ClaudeDecision,
                ..new_mail("m1")
            },
        )
        .await;
        let message_key = domain::MessageKey::new("<a@example.test>").unwrap();
        mails.edit(id, |_, now| {
            now.provider_id = pid("m2");
            now.location = Location::Junk;
            now.message_key = Some(message_key.clone());
        });

        let pending = mails.pending(AccountId::new(1), since()).await.unwrap();

        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].provider_id, pid("m2"));
        assert_eq!(pending[0].location, Location::Junk);
        assert_eq!(pending[0].message_key, Some(message_key));
    }

    #[tokio::test]
    async fn in_memory_writes_refuse_the_id_of_another_row() {
        let mails = InMemoryMails::new();
        let m1 = store(&mails, new_mail("m1")).await;
        store(&mails, new_mail("m2")).await;
        let mut elsewhere = new_mail("m3");
        elsewhere.meta.account = AccountId::new(2);
        store(&mails, elsewhere).await;
        let before = mails.now(m1).unwrap();
        let stored = domain::Stored {
            provider_id: before.provider_id.clone(),
            message_key: None,
            location: before.location.clone(),
            is_read: before.is_read,
            received_at: since(),
            gone_since: None,
        };
        let update = |id: &str| domain::MailUpdate {
            provider_id: Some(pid(id)),
            location: Some(Location::Junk),
            ..domain::MailUpdate::default()
        };
        let result = ActionResult {
            status: domain::ActionStatus::Applied,
            location: Location::Junk,
            provider_id: pid("m2"),
            review: None,
            at: since(),
        };

        let reconciled = mails
            .reconcile(m1, &stored, &update("m2"), since(), since(), None)
            .await;
        let recorded = mails.record_action(m1, result, None).await;

        assert!(reconciled.is_err());
        assert!(matches!(recorded, Err(RecordError::Repository(_))));
        assert_eq!(mails.now(m1), Some(before));
        assert!(mails.recorded().is_empty());

        // The same id in another account is another mail.
        let written = mails
            .reconcile(m1, &stored, &update("m3"), since(), since(), None)
            .await;
        assert!(written.unwrap());
    }

    #[tokio::test]
    async fn fake_tagged_lists_only_the_keys_asked_for() {
        use ports::MailProvider;
        let fake = FakeMailProvider::new();
        fake.insert(fetched("m1", 1, Location::Inbox));
        fake.add_tag("m1", "work");
        fake.add_tag("m1", "old");
        let work = ("work".to_owned(), HashSet::from([pid("m1")]));
        let old = ("old".to_owned(), HashSet::from([pid("m1")]));

        assert_eq!(
            fake.tagged(&[key("work")]).await.unwrap().keys,
            vec![work.clone()]
        );
        assert!(fake.tagged(&[]).await.unwrap().keys.is_empty());

        fake.list_every_tag();
        assert_eq!(fake.tagged(&[]).await.unwrap().keys, [work, old]);
    }

    #[tokio::test]
    async fn in_memory_inventory_rows_pages_by_id_skips_pending_keeps_gone() {
        let mails = InMemoryMails::new();
        let new = |id: &str, status: Option<domain::ActionStatus>| {
            let f = fetched(id, 1, Location::Inbox);
            ports::NewMail {
                meta: f.meta,
                message_key: None,
                body: f.body,
                source: Location::Inbox,
                category: None,
                classification: None,
                classified_at: None,
                usage: None,
                ai_outcome: domain::AiOutcome::NotAsked,
                ai_tried_at: None,
                action: status.map(|_| domain::PlannedAction::Archive),
                action_status: status,
                action_origin: domain::ActionOrigin::ClaudeDecision,
            }
        };
        let mut ids = Vec::new();
        for (name, status) in [
            ("m1", None),
            ("m2", Some(domain::ActionStatus::Pending)),
            ("m3", None),
            ("m4", None),
        ] {
            let ports::Inserted::Stored(id) = mails.insert(new(name, status), None).await.unwrap()
            else {
                panic!("not stored");
            };
            ids.push(id);
        }
        let a = AccountId::new(1);
        let update = domain::MailUpdate {
            gone: Some(true),
            ..domain::MailUpdate::default()
        };
        let stored = |name: &str| domain::Stored {
            provider_id: ProviderMailId::new(name).unwrap(),
            message_key: None,
            location: Location::Inbox,
            is_read: None,
            received_at: Utc.with_ymd_and_hms(2026, 1, 2, 1, 0, 0).unwrap(),
            gone_since: None,
        };
        assert!(
            mails
                .reconcile(ids[2], &stored("m3"), &update, at(0), at(1), None)
                .await
                .unwrap()
        );
        let page = |rows: Vec<ReconcileRow>| rows.iter().map(|r| r.id).collect::<Vec<_>>();
        assert_eq!(
            page(mails.inventory_rows(a, None, 1).await.unwrap()),
            [ids[0]]
        );
        let second = mails.inventory_rows(a, Some(ids[0]), 1).await.unwrap();
        assert!(second[0].stored.is_gone());
        assert_eq!(page(second), [ids[2]]);
        assert_eq!(
            page(mails.inventory_rows(a, Some(ids[2]), 1).await.unwrap()),
            [ids[3]]
        );
        assert!(
            mails
                .inventory_rows(AccountId::new(2), None, 10)
                .await
                .unwrap()
                .is_empty()
        );
    }

    #[tokio::test]
    async fn scripted_classifier_returns_results_in_order() {
        let classifier = ScriptedClassifier::new();
        let refused = Ok(ClassifierOutcome::NoAnswer {
            kind: NoAnswer::Refused,
            usage: usage(),
        });
        let unavailable = Err(ClassifierError::Unavailable {
            detail: "down".to_owned(),
            retry_at: None,
            permanent: false,
        });
        classifier.push(refused.clone());
        classifier.push(unavailable.clone());
        let req = request(Language::En);
        assert_eq!(classifier.classify(&req).await, refused);
        assert_eq!(classifier.classify(&req).await, unavailable);
    }

    #[tokio::test]
    async fn scripted_classifier_records_requests() {
        let classifier = ScriptedClassifier::new();
        let req = request(Language::Fr);
        let _ = classifier.classify(&req).await;
        let requests = classifier.requests();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].language, Language::Fr);
        assert_eq!(requests[0].tags, req.tags);
    }

    #[tokio::test]
    async fn scripted_classifier_fails_when_empty() {
        let classifier = ScriptedClassifier::new();
        let result = classifier.classify(&request(Language::En)).await;
        assert!(matches!(result, Err(ClassifierError::Failed { .. })));
    }
}

/// An [`AuditLog`] that does not query: `list` records the query and
/// returns the page it was given, `purge_before` records its entry.
#[derive(Debug, Default)]
pub struct InMemoryAudit {
    page: Mutex<AuditPage>,
    last_query: Mutex<Option<AuditQuery>>,
    entries: Mutex<Vec<AuditEntry>>,
    cutoffs: Mutex<Vec<DateTime<Utc>>>,
    fail_purge: std::sync::atomic::AtomicBool,
}

impl InMemoryAudit {
    pub fn new() -> InMemoryAudit {
        InMemoryAudit::default()
    }

    /// The page `list` answers from now on.
    pub fn set_page(&self, page: AuditPage) {
        *self.page.lock().unwrap() = page;
    }

    /// Makes `purge_before` fail (after recording its cutoff) or work again.
    pub fn fail_purge(&self, fail: bool) {
        self.fail_purge
            .store(fail, std::sync::atomic::Ordering::SeqCst);
    }

    /// The query of the last `list` call.
    pub fn last_query(&self) -> Option<AuditQuery> {
        self.last_query.lock().unwrap().clone()
    }

    /// The cutoffs `purge_before` received.
    pub fn cutoffs(&self) -> Vec<DateTime<Utc>> {
        self.cutoffs.lock().unwrap().clone()
    }

    /// The entries `purge_before` received.
    pub fn entries(&self) -> Vec<AuditEntry> {
        self.entries.lock().unwrap().clone()
    }
}

#[async_trait]
impl AuditLog for InMemoryAudit {
    async fn list(&self, query: &AuditQuery) -> Result<AuditPage, RepositoryError> {
        *self.last_query.lock().unwrap() = Some(query.clone());
        Ok(self.page.lock().unwrap().clone())
    }

    async fn purge_before(
        &self,
        cutoff: DateTime<Utc>,
        entry: AuditEntry,
    ) -> Result<u64, RepositoryError> {
        self.cutoffs.lock().unwrap().push(cutoff);
        if self.fail_purge.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(failure("purge refused"));
        }
        self.entries.lock().unwrap().push(entry);
        Ok(0)
    }
}

#[derive(Debug, Default)]
struct MailState {
    mails: Vec<ports::FetchedMail>,
    calls: Vec<String>,
    fail_next: Option<ports::MailProviderError>,
    /// Fails the next call whose line starts with the prefix, each entry
    /// once, in order.
    fail_on: Vec<(String, ports::MailProviderError)>,
    /// Fails the next `move_to` once the mail has moved.
    lose_move: Option<(ports::MailProviderError, Option<ProviderMailId>)>,
    /// The next `locked_ids` answers `complete: false`.
    cut_locked: bool,
    cut_tagged: bool,
    /// Provider ids of the mails in a folder that takes no lock.
    keywordless: std::collections::HashSet<String>,
    /// `tagged` ignores its keys and lists every tag carried.
    lists_every_tag: bool,
    /// Tags a mail carries besides its main one, by provider id.
    extra_tags: std::collections::HashMap<String, Vec<String>>,
    /// Every `locked_ids` returns each id twice.
    duplicate_locked: bool,
    /// The flags `inventory` answers; `None` means everything covered.
    cut_inventory: Option<domain::InventoryComplete>,
    /// Every `list` answers `complete: false`.
    cut_listings: bool,
    /// Provider ids whose read state `list` reports as unknown.
    unknown_read: std::collections::HashSet<String>,
    /// Run once, before the fetch of the provider id.
    fetch_hooks: FetchHooks,
    /// Provider ids whose location `inventory` reports as unknown.
    no_location: std::collections::HashSet<String>,
    /// The HTML of a mail, by provider id.
    html: std::collections::HashMap<String, ports::MailHtml>,
    /// `fetch_html` never answers.
    html_hangs: bool,
    /// The files of a mail and their bytes, by provider id.
    attachments: std::collections::HashMap<String, Vec<(ports::ListedAttachment, Vec<u8>)>>,
    /// `attachments` never answers.
    attachments_hang: bool,
    /// `attachments` says that files may be missing.
    attachments_cut: bool,
    /// `attachment` never answers.
    attachment_hangs: bool,
    /// Files listed whose content is gone.
    lost_contents: std::collections::HashSet<String>,
}

type FetchHook = Box<dyn Fn() + Send + Sync>;

#[derive(Default)]
struct FetchHooks(Vec<(String, FetchHook)>);

impl std::fmt::Debug for FetchHooks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("FetchHooks").field(&self.0.len()).finish()
    }
}

impl MailState {
    /// Records the call, then fails it when `fail_next` is armed, or when
    /// `fail_on` names it.
    fn enter(&mut self, call: String) -> Result<(), ports::MailProviderError> {
        if let Some(at) = self
            .fail_on
            .iter()
            .position(|(prefix, _)| call.starts_with(prefix.as_str()))
        {
            self.calls.push(call);
            return Err(self.fail_on.remove(at).1);
        }
        self.calls.push(call);
        match self.fail_next.take() {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    fn find(
        &mut self,
        id: &ProviderMailId,
    ) -> Result<&mut ports::FetchedMail, ports::MailProviderError> {
        self.mails
            .iter_mut()
            .find(|m| &m.meta.provider_id == id)
            .ok_or(ports::MailProviderError::NotFound)
    }

    fn listing(&self, mut kept: Vec<&ports::FetchedMail>, limit: usize) -> ports::Listing {
        kept.sort_by_key(|a| std::cmp::Reverse(a.meta.received_at));
        let complete = kept.len() <= limit && !self.cut_listings;
        let unknown = &self.unknown_read;
        let items = kept
            .into_iter()
            .take(limit)
            .map(|m| ports::Listed {
                id: m.meta.provider_id.clone(),
                key: m.message_key.clone(),
                is_read: if unknown.contains(m.meta.provider_id.as_str()) {
                    None
                } else {
                    Some(m.meta.is_read.unwrap_or(false))
                },
            })
            .collect();
        ports::Listing { items, complete }
    }
}

/// An in-memory mailbox. Every call is recorded in [`calls`](Self::calls);
/// [`fail_next`](Self::fail_next) makes the next call fail once.
#[derive(Debug, Default)]
pub struct FakeMailProvider(Mutex<MailState>);

impl FakeMailProvider {
    pub fn new() -> std::sync::Arc<FakeMailProvider> {
        std::sync::Arc::new(FakeMailProvider::default())
    }

    pub fn insert(&self, mail: ports::FetchedMail) {
        self.0.lock().unwrap().mails.push(mail);
    }

    /// The mail as it stands now.
    pub fn mail(&self, id: &str) -> Option<ports::FetchedMail> {
        let state = self.0.lock().unwrap();
        state
            .mails
            .iter()
            .find(|m| m.meta.provider_id.as_str() == id)
            .cloned()
    }

    /// One line per call, with the `Debug` of its arguments.
    pub fn calls(&self) -> Vec<String> {
        self.0.lock().unwrap().calls.clone()
    }

    /// The next `locked_ids` answers `complete: false`, ids as stored.
    pub fn cut_locked_ids(&self) {
        self.0.lock().unwrap().cut_locked = true;
    }

    /// From now on the folder of the mail takes no lock, or takes them.
    pub fn refuse_locks(&self, id: &str, refuse: bool) {
        let mut state = self.0.lock().unwrap();
        if refuse {
            state.keywordless.insert(id.to_owned());
        } else {
            state.keywordless.remove(id);
        }
    }

    /// From now on `tagged` lists every tag the mails carry, whatever the
    /// keys asked for, as Gmail does: the tag of a deleted key included.
    /// By default it lists only the keys asked for, as Outlook does.
    pub fn list_every_tag(&self) {
        self.0.lock().unwrap().lists_every_tag = true;
    }

    /// The next `tagged` answers `complete: false`, items as stored.
    pub fn cut_tagged(&self) {
        self.0.lock().unwrap().cut_tagged = true;
    }

    /// An extra tag on a stored mail, besides its main one: a label added
    /// in the webmail. A write of the tag clears it.
    pub fn add_tag(&self, id: &str, tag: &str) {
        let mut state = self.0.lock().unwrap();
        assert!(
            state
                .mails
                .iter()
                .any(|m| m.meta.provider_id.as_str() == id),
            "add_tag: unknown mail"
        );
        state
            .extra_tags
            .entry(id.to_owned())
            .or_default()
            .push(tag.to_owned());
    }

    /// Renames a stored mail without recording a call: a provider that
    /// changes the id on a move. Its extra tags follow.
    pub fn change_id(&self, old: &str, new: &str) {
        let mut state = self.0.lock().unwrap();
        let mail = state
            .mails
            .iter_mut()
            .find(|m| m.meta.provider_id.as_str() == old)
            .expect("change_id: unknown mail");
        mail.meta.provider_id = ProviderMailId::new(new).unwrap();
        if let Some(tags) = state.extra_tags.remove(old) {
            state.extra_tags.insert(new.to_owned(), tags);
        }
        if let Some(html) = state.html.remove(old) {
            state.html.insert(new.to_owned(), html);
        }
        if let Some(files) = state.attachments.remove(old) {
            state.attachments.insert(new.to_owned(), files);
        }
    }

    /// The HTML of a mail, without an image.
    pub fn set_html(&self, id: &str, html: &str) {
        let html = ports::MailHtml {
            html: html.to_owned(),
            images: vec![],
            complete: true,
        };
        self.0.lock().unwrap().html.insert(id.to_owned(), html);
    }

    /// The HTML of a mail, and the images it refers to.
    pub fn set_html_with_images(&self, id: &str, html: &str, images: Vec<ports::InlineImage>) {
        self.set_html(id, html);
        self.0.lock().unwrap().html.get_mut(id).unwrap().images = images;
    }

    /// The mail is plain text again.
    pub fn clear_html(&self, id: &str) {
        self.0.lock().unwrap().html.remove(id);
    }

    /// What `attachments` lists for the mail, each file with the bytes
    /// `attachment` gives for it.
    pub fn set_attachments(&self, id: &str, files: Vec<(ports::ListedAttachment, Vec<u8>)>) {
        let mut state = self.0.lock().unwrap();
        state.attachments.insert(id.to_owned(), files);
    }

    /// The mail still lists the file, but `attachment` answers `Gone`.
    pub fn lose_content(&self, attachment: &str) {
        let mut state = self.0.lock().unwrap();
        state.lost_contents.insert(attachment.to_owned());
    }

    /// From now on `attachments` says that files may be missing.
    pub fn attachments_cut(&self) {
        self.0.lock().unwrap().attachments_cut = true;
    }

    /// From now on `attachments` never answers.
    pub fn attachments_hang(&self) {
        self.0.lock().unwrap().attachments_hang = true;
    }

    /// From now on `attachment` never answers, or answers again.
    pub fn attachment_hangs(&self, hangs: bool) {
        self.0.lock().unwrap().attachment_hangs = hangs;
    }

    /// Makes `fetch_html` wait for ever.
    pub fn html_hangs(&self) {
        self.0.lock().unwrap().html_hangs = true;
    }

    /// Every tag a stored mail carries, main and extra, sorted.
    pub fn tags(&self, id: &str) -> Vec<String> {
        let state = self.0.lock().unwrap();
        let mut tags: Vec<String> = state
            .mails
            .iter()
            .find(|m| m.meta.provider_id.as_str() == id)
            .and_then(|m| m.tag.clone())
            .into_iter()
            .chain(state.extra_tags.get(id).cloned().unwrap_or_default())
            .collect();
        tags.sort();
        tags
    }

    /// From now on every `list` answers `complete: false`, as a listing
    /// cut at its limit does.
    pub fn cut_listings(&self) {
        self.0.lock().unwrap().cut_listings = true;
    }

    /// From now on `inventory` lists the mail with no location.
    pub fn clear_location(&self, id: &str) {
        self.0.lock().unwrap().no_location.insert(id.to_owned());
    }

    /// From now on `inventory` answers `complete`, until called again.
    pub fn cut_inventory(&self, complete: domain::InventoryComplete) {
        self.0.lock().unwrap().cut_inventory = Some(complete);
    }

    /// From now on `locked_ids` returns each id twice.
    pub fn duplicate_locked_ids(&self) {
        self.0.lock().unwrap().duplicate_locked = true;
    }

    /// Changes the lock of a stored mail without recording a call: a
    /// change made in the webmail.
    pub fn set_box_lock(&self, id: &str, locked: bool) {
        let mut state = self.0.lock().unwrap();
        let mail = state
            .mails
            .iter_mut()
            .find(|m| m.meta.provider_id.as_str() == id)
            .expect("set_box_lock: unknown mail");
        mail.meta.locked = locked;
    }

    /// Moves a stored mail without recording a call: a change made in
    /// the webmail.
    pub fn set_box_location(&self, id: &str, location: Location) {
        let mut state = self.0.lock().unwrap();
        let mail = state
            .mails
            .iter_mut()
            .find(|m| m.meta.provider_id.as_str() == id)
            .expect("set_box_location: unknown mail");
        mail.meta.location = location;
    }

    /// Changes the reception date of a stored mail without recording a
    /// call: what the provider now reports for it.
    pub fn set_box_received_at(&self, id: &str, received_at: DateTime<Utc>) {
        let mut state = self.0.lock().unwrap();
        let mail = state
            .mails
            .iter_mut()
            .find(|m| m.meta.provider_id.as_str() == id)
            .expect("set_box_received_at: unknown mail");
        mail.meta.received_at = received_at;
    }

    /// Changes the read flag of a stored mail without recording a call:
    /// a change made in the webmail.
    pub fn set_box_read(&self, id: &str, read: bool) {
        let mut state = self.0.lock().unwrap();
        let mail = state
            .mails
            .iter_mut()
            .find(|m| m.meta.provider_id.as_str() == id)
            .expect("set_box_read: unknown mail");
        mail.meta.is_read = Some(read);
    }

    /// From now on `list` reports the read state of a stored mail as
    /// unknown, as a Gmail listing whose unread listing was cut does.
    pub fn set_box_read_unknown(&self, id: &str) {
        let mut state = self.0.lock().unwrap();
        assert!(
            state
                .mails
                .iter()
                .any(|m| m.meta.provider_id.as_str() == id),
            "set_box_read_unknown: unknown mail"
        );
        state.unknown_read.insert(id.to_owned());
    }

    /// Removes a stored mail without recording a call: deleted for good
    /// in the webmail.
    pub fn remove_from_box(&self, id: &str) {
        self.0
            .lock()
            .unwrap()
            .mails
            .retain(|m| m.meta.provider_id.as_str() != id);
    }

    pub fn fail_next(&self, error: ports::MailProviderError) {
        self.0.lock().unwrap().fail_next = Some(error);
    }

    /// Runs `hook` once, before the fetch of the mail `id` is recorded
    /// and answered: to change the world in the middle of a pass. The hook
    /// runs outside the mailbox's lock.
    pub fn on_fetch(&self, id: &str, hook: impl Fn() + Send + Sync + 'static) {
        self.0
            .lock()
            .unwrap()
            .fetch_hooks
            .0
            .push((id.to_owned(), Box::new(hook)));
    }

    /// Fails the next call whose [`calls`](Self::calls) line starts with
    /// `prefix` (`"move_to"`), once, and lets the others through: to fail a
    /// write that follows a fetch inside one use case. Each call arms one
    /// more failure; the first armed prefix that matches is used.
    pub fn fail_on(&self, prefix: &str, error: ports::MailProviderError) {
        self.0
            .lock()
            .unwrap()
            .fail_on
            .push((prefix.to_owned(), error));
    }

    /// The next `move_to` moves the mail, then fails with `error`: a move
    /// whose answer was lost.
    pub fn lose_move_answer(&self, error: ports::MailProviderError) {
        self.0.lock().unwrap().lose_move = Some((error, None));
    }

    /// As [`lose_move_answer`](Self::lose_move_answer), on a provider that
    /// gives the moved mail another id.
    pub fn lose_move_answer_and_id(&self, error: ports::MailProviderError, new: &str) {
        let new = ProviderMailId::new(new).unwrap();
        self.0.lock().unwrap().lose_move = Some((error, Some(new)));
    }
}

#[async_trait]
impl ports::MailProvider for FakeMailProvider {
    async fn list(
        &self,
        scope: ports::ListScope,
        since: DateTime<Utc>,
        limit: usize,
    ) -> Result<ports::Listing, ports::MailProviderError> {
        let mut state = self.0.lock().unwrap();
        state.enter(format!("list {scope:?} {since} {limit}"))?;
        let wanted = match scope {
            ports::ListScope::Inbox => Location::Inbox,
            ports::ListScope::Junk => Location::Junk,
            ports::ListScope::Sent => Location::Sent,
        };
        let kept = state
            .mails
            .iter()
            .filter(|m| m.meta.location == wanted && m.meta.received_at >= since)
            .collect();
        Ok(state.listing(kept, limit))
    }

    async fn fetch(
        &self,
        id: &ProviderMailId,
    ) -> Result<ports::FetchedMail, ports::MailProviderError> {
        let hook = {
            let mut state = self.0.lock().unwrap();
            let hooks = &mut state.fetch_hooks.0;
            hooks
                .iter()
                .position(|(hooked, _)| hooked == id.as_str())
                .map(|at| hooks.remove(at).1)
        };
        if let Some(hook) = hook {
            hook();
        }
        let mut state = self.0.lock().unwrap();
        state.enter(format!("fetch {}", id.as_str()))?;
        state.find(id).cloned()
    }

    /// The mails of the fake are plain text, but those of `set_html`.
    async fn fetch_html(
        &self,
        id: &ProviderMailId,
    ) -> Result<Option<ports::MailHtml>, ports::MailProviderError> {
        let hangs = {
            let mut state = self.0.lock().unwrap();
            state.enter(format!("fetch_html {}", id.as_str()))?;
            state.html_hangs
        };
        if hangs {
            std::future::pending::<()>().await;
        }
        let mut state = self.0.lock().unwrap();
        state.find(id)?;
        Ok(state.html.get(id.as_str()).cloned())
    }

    async fn attachments(
        &self,
        id: &ProviderMailId,
    ) -> Result<ports::ListedAttachments, ports::MailProviderError> {
        let hangs = {
            let mut state = self.0.lock().unwrap();
            state.enter(format!("attachments {}", id.as_str()))?;
            state.attachments_hang
        };
        if hangs {
            std::future::pending::<()>().await;
        }
        let mut state = self.0.lock().unwrap();
        state.find(id)?;
        let files = state.attachments.get(id.as_str()).into_iter().flatten();
        Ok(ports::ListedAttachments {
            files: files.map(|(listed, _)| listed.clone()).collect(),
            complete: !state.attachments_cut,
        })
    }

    async fn attachment(
        &self,
        id: &ProviderMailId,
        attachment: &domain::AttachmentId,
        max: usize,
    ) -> Result<ports::AttachmentContent, ports::MailProviderError> {
        let hangs = {
            let mut state = self.0.lock().unwrap();
            let call = format!("attachment {} {}", id.as_str(), attachment.as_str());
            state.enter(call)?;
            state.attachment_hangs
        };
        if hangs {
            std::future::pending::<()>().await;
        }
        let mut state = self.0.lock().unwrap();
        state.find(id)?;
        if state.lost_contents.contains(attachment.as_str()) {
            return Ok(ports::AttachmentContent::Gone);
        }
        let mut files = state.attachments.get(id.as_str()).into_iter().flatten();
        Ok(match files.find(|(listed, _)| &listed.id == attachment) {
            None => ports::AttachmentContent::Gone,
            Some((_, bytes)) if bytes.len() > max => ports::AttachmentContent::TooLarge,
            Some((_, bytes)) => ports::AttachmentContent::Bytes(bytes.clone()),
        })
    }

    async fn locate(
        &self,
        id: &ProviderMailId,
        key: Option<&domain::MessageKey>,
    ) -> Result<domain::Located, ports::MailProviderError> {
        let mut state = self.0.lock().unwrap();
        state.enter(format!("locate {}", id.as_str()))?;
        let mail = state
            .mails
            .iter()
            .find(|m| &m.meta.provider_id == id)
            .or_else(|| {
                let key = key?;
                state
                    .mails
                    .iter()
                    .find(|m| m.message_key.as_ref() == Some(key))
            })
            .ok_or(ports::MailProviderError::NotFound)?;
        Ok(domain::Located {
            id: mail.meta.provider_id.clone(),
            location: mail.meta.location.clone(),
        })
    }

    async fn move_to(
        &self,
        id: &ProviderMailId,
        from: &Location,
        to: &domain::Move,
    ) -> Result<ProviderMailId, ports::MailProviderError> {
        let mut state = self.0.lock().unwrap();
        state.enter(format!("move_to {} {from:?} {to:?}", id.as_str()))?;
        let mail = state.find(id)?;
        mail.meta.location = match to {
            domain::Move::Inbox => Location::Inbox,
            domain::Move::Archive => Location::Archive,
            domain::Move::Junk => Location::Junk,
            domain::Move::Trash => Location::Trash,
            domain::Move::Folder(path) => Location::Folder(path.clone()),
        };
        match state.lose_move.take() {
            Some((error, new)) => {
                if let Some(new) = new {
                    state.find(id)?.meta.provider_id = new;
                }
                Err(error)
            }
            None => Ok(id.clone()),
        }
    }

    async fn set_tag(
        &self,
        id: &ProviderMailId,
        tag: Option<&TagKey>,
    ) -> Result<(), ports::MailProviderError> {
        let mut state = self.0.lock().unwrap();
        let tag = tag.map(|t| t.as_str().to_owned());
        state.enter(format!("set_tag {} {tag:?}", id.as_str()))?;
        state.find(id)?.tag = tag;
        state.extra_tags.remove(id.as_str());
        Ok(())
    }

    async fn set_tag_many(
        &self,
        ids: &[ProviderMailId],
        tag: &TagKey,
    ) -> Result<(), ports::MailProviderError> {
        if ids.is_empty() {
            return Ok(());
        }
        let mut state = self.0.lock().unwrap();
        let listed = ids
            .iter()
            .map(ProviderMailId::as_str)
            .collect::<Vec<_>>()
            .join(",");
        state.enter(format!("set_tag_many {} {listed}", tag.as_str()))?;
        // Look every id up first, so an unknown one changes nothing.
        for id in ids {
            state.find(id)?;
        }
        for id in ids {
            state.find(id)?.tag = Some(tag.as_str().to_owned());
            state.extra_tags.remove(id.as_str());
        }
        Ok(())
    }

    async fn set_locked(
        &self,
        id: &ProviderMailId,
        locked: bool,
    ) -> Result<ports::LockWritten, ports::MailProviderError> {
        let mut state = self.0.lock().unwrap();
        state.enter(format!("set_locked {} {locked}", id.as_str()))?;
        let refuses = state.keywordless.contains(id.as_str());
        let mail = state.find(id)?;
        if refuses && mail.meta.locked != locked {
            return Ok(ports::LockWritten::Unsupported);
        }
        mail.meta.locked = locked;
        Ok(ports::LockWritten::Yes)
    }

    async fn set_read(
        &self,
        id: &ProviderMailId,
        read: bool,
    ) -> Result<(), ports::MailProviderError> {
        let mut state = self.0.lock().unwrap();
        state.enter(format!("set_read {} {read}", id.as_str()))?;
        state.find(id)?.meta.is_read = Some(read);
        Ok(())
    }

    async fn tagged(&self, keys: &[TagKey]) -> Result<ports::Tagged, ports::MailProviderError> {
        let mut state = self.0.lock().unwrap();
        let asked: Vec<String> = keys.iter().map(|k| k.as_str().to_owned()).collect();
        state.enter(format!("tagged {}", asked.join(",")))?;
        let every = state.lists_every_tag;
        // One set per distinct tag string, in first-seen order: the main
        // tag of each mail, then its extra tags.
        let mut keys: Vec<(String, HashSet<ProviderMailId>)> = Vec::new();
        for m in &state.mails {
            let id = &m.meta.provider_id;
            let extra = state.extra_tags.get(id.as_str());
            let carried = m.tag.iter().chain(extra.into_iter().flatten());
            for tag in carried.filter(|tag| every || asked.contains(tag)) {
                match keys.iter_mut().find(|(key, _)| key == tag) {
                    Some((_, ids)) => {
                        ids.insert(id.clone());
                    }
                    None => keys.push((tag.clone(), HashSet::from([id.clone()]))),
                }
            }
        }
        let complete = !std::mem::take(&mut state.cut_tagged);
        Ok(ports::Tagged { keys, complete })
    }

    async fn locked_ids(&self) -> Result<ports::LockedIds, ports::MailProviderError> {
        let mut state = self.0.lock().unwrap();
        state.enter("locked_ids".to_owned())?;
        let mut ids: Vec<ProviderMailId> = state
            .mails
            .iter()
            .filter(|m| m.meta.locked)
            .map(|m| m.meta.provider_id.clone())
            .collect();
        if state.duplicate_locked {
            ids = ids.iter().flat_map(|id| [id.clone(), id.clone()]).collect();
        }
        let complete = !std::mem::take(&mut state.cut_locked);
        Ok(ports::LockedIds { ids, complete })
    }

    async fn inventory(&self, limit: usize) -> Result<ports::Inventory, ports::MailProviderError> {
        let mut state = self.0.lock().unwrap();
        state.enter(format!("inventory {limit}"))?;
        let complete = state.cut_inventory.unwrap_or(domain::InventoryComplete {
            present: true,
            locations: true,
            read: true,
        });
        let mails = state
            .mails
            .iter()
            .map(|m| domain::Inventoried {
                provider_id: m.meta.provider_id.clone(),
                key: m.message_key.clone(),
                location: (!state.no_location.contains(m.meta.provider_id.as_str()))
                    .then(|| m.meta.location.clone()),
                is_read: Some(m.meta.is_read.unwrap_or(false)),
            })
            .collect();
        Ok(ports::Inventory { mails, complete })
    }

    async fn folders(&self) -> Result<Vec<domain::FolderPath>, ports::MailProviderError> {
        let mut state = self.0.lock().unwrap();
        state.enter("folders".to_owned())?;
        let mut paths: Vec<domain::FolderPath> = state
            .mails
            .iter()
            .filter_map(|m| match &m.meta.location {
                Location::Folder(p) => Some(p.clone()),
                _ => None,
            })
            .collect();
        paths.sort_by_key(|p| p.to_path_string());
        paths.dedup();
        Ok(paths)
    }
}

/// A connector whose `open` returns one given [`FakeMailProvider`] and
/// records the account ids it was asked for and the last sink.
pub struct FakeMailConnector {
    provider: std::sync::Arc<dyn ports::MailProvider>,
    opened: Mutex<Vec<AccountId>>,
    sink: Mutex<Option<std::sync::Arc<dyn ports::CredentialsSink>>>,
    fail_next: Mutex<Option<ports::MailProviderError>>,
}

impl FakeMailConnector {
    pub fn new(provider: std::sync::Arc<FakeMailProvider>) -> FakeMailConnector {
        FakeMailConnector::over(provider)
    }

    /// A connector that opens any provider, such as a wrapper around a
    /// [`FakeMailProvider`].
    pub fn over(provider: std::sync::Arc<dyn ports::MailProvider>) -> FakeMailConnector {
        FakeMailConnector {
            provider,
            opened: Mutex::new(Vec::new()),
            sink: Mutex::new(None),
            fail_next: Mutex::new(None),
        }
    }

    pub fn opened(&self) -> Vec<AccountId> {
        self.opened.lock().unwrap().clone()
    }

    /// The sink of the last `open`, `None` before the first.
    pub fn sink(&self) -> Option<std::sync::Arc<dyn ports::CredentialsSink>> {
        self.sink.lock().unwrap().clone()
    }

    /// Makes the next `open` fail with `error`, once.
    pub fn fail_next(&self, error: ports::MailProviderError) {
        *self.fail_next.lock().unwrap() = Some(error);
    }
}

impl std::fmt::Debug for FakeMailConnector {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FakeMailConnector")
            .field("opened", &self.opened)
            .finish_non_exhaustive()
    }
}

#[async_trait]
impl ports::MailConnector for FakeMailConnector {
    async fn open(
        &self,
        account: AccountId,
        _credentials: ports::ProviderCredentials,
        sink: std::sync::Arc<dyn ports::CredentialsSink>,
    ) -> Result<std::sync::Arc<dyn ports::MailProvider>, ports::MailProviderError> {
        self.opened.lock().unwrap().push(account);
        *self.sink.lock().unwrap() = Some(sink);
        if let Some(error) = self.fail_next.lock().unwrap().take() {
            return Err(error);
        }
        Ok(self.provider.clone())
    }
}

#[derive(Default)]
struct SinkState {
    calls: Vec<(String, String)>,
    accounts: Vec<AccountId>,
    fail_next: bool,
    refuse_next: bool,
}

/// A [`ports::CredentialsSink`] that records what it is given and accepts
/// it, unless told otherwise for the next call. No `Debug`: it holds
/// credentials.
#[derive(Default)]
pub struct RecordingSink(Mutex<SinkState>);

impl RecordingSink {
    pub fn new() -> RecordingSink {
        RecordingSink::default()
    }

    /// The account of each call, in the order of [`calls`](Self::calls).
    pub fn accounts(&self) -> Vec<AccountId> {
        self.0.lock().unwrap().accounts.clone()
    }

    /// The `previous` and `new` values of each call, failed ones included.
    pub fn calls(&self) -> Vec<(String, String)> {
        self.0.lock().unwrap().calls.clone()
    }

    /// Makes the next call fail, once.
    pub fn fail_next(&self) {
        self.0.lock().unwrap().fail_next = true;
    }

    /// Makes the next call answer `Ok(false)`, once.
    pub fn refuse_next(&self) {
        self.0.lock().unwrap().refuse_next = true;
    }
}

#[async_trait]
impl ports::CredentialsSink for RecordingSink {
    async fn store(
        &self,
        account: AccountId,
        previous: &ports::ProviderCredentials,
        new: &ports::ProviderCredentials,
    ) -> Result<bool, RepositoryError> {
        let mut state = self.0.lock().unwrap();
        state.accounts.push(account);
        state
            .calls
            .push((previous.expose().to_owned(), new.expose().to_owned()));
        if std::mem::take(&mut state.fail_next) {
            return Err(RepositoryError("sink failure".into()));
        }
        Ok(!std::mem::take(&mut state.refuse_next))
    }
}

/// A gate over doubles of its own and no budget, for `Deps` literals whose
/// tests never classify.
pub fn idle_gate() -> std::sync::Arc<crate::ClassifierGate> {
    use std::sync::Arc;
    Arc::new(crate::ClassifierGate::new(
        Arc::new(ScriptedClassifier::new()),
        Arc::new(FixedClock::new(
            chrono::TimeZone::with_ymd_and_hms(&Utc, 2026, 1, 1, 0, 0, 0).unwrap(),
        )),
        Arc::new(InMemoryClassifierSpend::new()),
        Arc::new(RecordingBus::new()),
        domain::Budget::Unlimited,
    ))
}

/// The pruned total of each account (the resync state's `pruned_total`):
/// [`InMemoryMails::prune`] counts each removal, [`InMemoryResync`]
/// reports it. [`InMemoryMails::with_resync`] makes both share one.
pub type PrunedTotals = std::sync::Arc<Mutex<HashMap<AccountId, u64>>>;

#[derive(Debug, Default)]
struct MailsState {
    next_id: i64,
    /// Bumped by `prune`; shared with an `InMemoryResync` when linked.
    totals: PrunedTotals,
    rows: Vec<(MailId, NewMail, Option<ActionResult>)>,
    audit: Vec<AuditEntry>,
    fail_next: Option<RepositoryError>,
    gone: Vec<AccountId>,
    vanish_on_record: bool,
    already_known_on_insert: bool,
    /// Set by `refuse_repairs`: `repair_received_at` answers `false`.
    refuse_repairs: bool,
    /// `(floor, ceiling)` of every `repair_received_at` call, in order.
    repair_bounds: Vec<(DateTime<Utc>, DateTime<Utc>)>,
    /// Rows set with `set_pending`, replacing the derived ones by id.
    pending: Vec<PendingMail>,
    /// The last `defer_action` of each row: failures, not before.
    deferred: std::collections::HashMap<MailId, (u32, DateTime<Utc>)>,
    /// Every `record_action` that was accepted, in order.
    recorded: Vec<(MailId, ActionResult, Option<AuditEntry>)>,
    /// Locks set with `set_lock` or `mirror_lock`: (locked, locked_remote).
    locks: std::collections::HashMap<MailId, (bool, bool)>,
    /// When a lock was last written with `set_locks` or `lock_sent`.
    lock_changed: std::collections::HashMap<MailId, DateTime<Utc>>,
    /// The passes that refused a mail to the lock mirror.
    lock_tries: std::collections::HashMap<MailId, u32>,
    /// Applied right after the next `lock_states` or `lock_targets` returns.
    change_after_read: Option<(MailId, bool, bool)>,
    /// The current state of each row, written by `insert`, `record_action`
    /// and `reconcile`: a later write of either kind wins.
    current: std::collections::HashMap<MailId, MailNow>,
    /// Applied right after the next `reconcile_rows` returns, as a
    /// `record_action` would.
    touch_after_read: Option<(MailId, Location, DateTime<Utc>)>,
    /// Run once, the lock released, right after the next `label_rows`
    /// returns.
    after_label_rows: Option<MailsHook>,
    /// Fails the next `remember_rejection` only, once.
    fail_next_remember: Option<RepositoryError>,
    /// The moves the user asked for, by job.
    move_jobs: std::collections::HashMap<domain::JobId, MoveJobRow>,
    muted: std::collections::HashSet<(AccountId, domain::ThreadId)>,
    corrections: std::collections::HashMap<MailId, domain::Correction>,
    /// The phishing flags the user set or cleared.
    phishing: std::collections::HashMap<MailId, bool>,
    left_out: std::collections::BTreeSet<MailId>,
    settled: std::collections::BTreeSet<MailId>,
    /// Tags deleted while the mailbox answers.
    deleted_tags: std::collections::HashSet<domain::TagKey>,
    /// Mutes a conversation right before the next insert, once.
    mute_before_insert: Option<(AccountId, domain::ThreadId)>,
}

#[derive(Debug)]
struct MoveJobRow {
    to: domain::UserMove,
    undone: bool,
    trusted: Option<String>,
    mails: std::collections::BTreeMap<i64, (&'static str, Option<ports::MoveOrigin>)>,
}

/// A change made to [`InMemoryMails`] by a hook, as a concurrent writer
/// would.
pub struct MailsHook(Box<dyn FnOnce(&InMemoryMails) + Send>);

impl std::fmt::Debug for MailsHook {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("MailsHook")
    }
}

/// What `InMemoryMails` holds of a row beyond the insert: the columns the
/// server and reconciliation both write.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MailNow {
    pub location: Location,
    pub is_read: Option<bool>,
    pub provider_id: ProviderMailId,
    pub message_key: Option<domain::MessageKey>,
    pub review: Option<domain::Review>,
    pub review_at: Option<DateTime<Utc>>,
    pub gone_since: Option<DateTime<Utc>>,
    /// Set by `record_action` and by a move, never by `reconcile`.
    pub touched_at: Option<DateTime<Utc>>,
    /// When the user last moved it.
    pub moved_at: Option<DateTime<Utc>>,
    /// Set by `set_read`.
    pub read_set_at: Option<DateTime<Utc>>,
    pub read_asked_at: Option<DateTime<Utc>>,
}

impl MailsState {
    fn is_muted(&self, mail: &NewMail) -> bool {
        let thread = mail.meta.thread.clone();
        thread.is_some_and(|thread| self.muted.contains(&(mail.meta.account, thread)))
    }

    /// The lock columns of a row: the stored ones, else the insert's.
    fn lock_of(&self, id: MailId, mail: &NewMail) -> (bool, bool) {
        self.locks
            .get(&id)
            .copied()
            .unwrap_or((mail.meta.locked, mail.meta.locked))
    }

    /// The lock of a row that is not gone.
    fn lock_state(&self, id: MailId, mail: &NewMail) -> Option<ports::LockState> {
        let now = &self.current[&id];
        let (locked, locked_remote) = self.lock_of(id, mail);
        now.gone_since.is_none().then(|| ports::LockState {
            id,
            account: mail.meta.account,
            provider_id: now.provider_id.clone(),
            message_key: now.message_key.clone(),
            subject: mail.meta.subject.clone(),
            locked,
            locked_remote,
            lock_tries: self.lock_tries.get(&id).copied().unwrap_or(0),
            lock_changed_at: self.lock_changed.get(&id).copied(),
            moved_at: now.moved_at,
        })
    }

    /// The row of `account` that holds `provider_id` now: a move or a
    /// reconciliation may have changed the inserted one.
    fn holder(&self, account: AccountId, provider_id: &ProviderMailId) -> Option<MailId> {
        self.rows
            .iter()
            .find(|(id, mail, _)| {
                mail.meta.account == account && &self.current[id].provider_id == provider_id
            })
            .map(|(id, _, _)| *id)
    }

    /// SQLite's `UNIQUE (account_id, provider_id)`: an error when giving
    /// the row `id` that provider id would repeat another row's.
    fn check_unique(
        &self,
        id: MailId,
        provider_id: &ProviderMailId,
    ) -> Result<(), RepositoryError> {
        let account = self
            .rows
            .iter()
            .find(|(row, _, _)| *row == id)
            .map(|(_, mail, _)| mail.meta.account);
        match account.and_then(|account| self.holder(account, provider_id)) {
            Some(holder) if holder != id => Err(RepositoryError(
                "UNIQUE constraint failed: mails.account_id, mails.provider_id".into(),
            )),
            _ => Ok(()),
        }
    }
}

/// A [`MailRepository`] in memory: rows in insertion order, with the audit
/// entries completed as the SQLite adapter does on `insert` (`resource_id`
/// is the mail id); `record_action` keeps the entry as given.
#[derive(Debug, Default)]
pub struct InMemoryMails(Mutex<MailsState>);

impl InMemoryMails {
    pub fn new() -> std::sync::Arc<InMemoryMails> {
        std::sync::Arc::new(InMemoryMails::default())
    }

    /// Mails whose `prune` counts in `resync`'s pruned totals, as the
    /// SQLite adapter writes both tables in one transaction.
    pub fn with_resync(resync: &InMemoryResync) -> std::sync::Arc<InMemoryMails> {
        let mails = InMemoryMails::default();
        mails.0.lock().unwrap().totals = resync.pruned_totals.clone();
        std::sync::Arc::new(mails)
    }

    /// The rows `prune` removed for the account.
    pub fn pruned_total(&self, account: AccountId) -> u64 {
        let totals = self.0.lock().unwrap().totals.clone();
        let total = totals.lock().unwrap().get(&account).copied();
        total.unwrap_or(0)
    }

    /// Fails the next call, whichever it is, once.
    pub fn fail_next(&self, error: RepositoryError) {
        self.0.lock().unwrap().fail_next = Some(error);
    }

    /// Every later `repair_received_at` answers `Ok(false)` without
    /// writing, as when the guard refuses the row.
    pub fn refuse_repairs(&self) {
        self.0.lock().unwrap().refuse_repairs = true;
    }

    /// The `(floor, ceiling)` of each `repair_received_at` call.
    pub fn repair_bounds(&self) -> Vec<(DateTime<Utc>, DateTime<Utc>)> {
        self.0.lock().unwrap().repair_bounds.clone()
    }

    /// The account counts as deleted: every insert for it returns
    /// `AccountGone`.
    pub fn gone(&self, account: AccountId) {
        self.0.lock().unwrap().gone.push(account);
    }

    /// The rows go missing between the insert and `record_action`, as when
    /// the account is removed meanwhile: `record_action` returns `NotFound`.
    pub fn vanish_on_record(&self) {
        self.0.lock().unwrap().vanish_on_record = true;
    }

    /// The failures and the next try `defer_action` last wrote for the row,
    /// `None` when it never did.
    pub fn deferred(&self, id: MailId) -> Option<(u32, DateTime<Utc>)> {
        self.0.lock().unwrap().deferred.get(&id).copied()
    }

    /// `insert` reports `AlreadyKnown` while `exists` says no: a concurrent
    /// run stored the mail between the two calls.
    pub fn already_known_on_insert(&self) {
        self.0.lock().unwrap().already_known_on_insert = true;
    }

    /// Makes `mail` the pending mail with its id, replacing the one
    /// derived from the stored row; an id not stored is listed for every
    /// account.
    pub fn set_pending(&self, mail: PendingMail) {
        let mut state = self.0.lock().unwrap();
        state.pending.retain(|p| p.id != mail.id);
        state.pending.push(mail);
    }

    /// Sets both lock columns of a stored row, as a user lock would.
    pub fn set_lock(&self, id: MailId, locked: bool, locked_remote: bool) {
        self.0
            .lock()
            .unwrap()
            .locks
            .insert(id, (locked, locked_remote));
    }

    /// The row's lock columns: (locked, locked_remote). A row starts at
    /// `(meta.locked, meta.locked)`.
    pub fn lock(&self, id: MailId) -> (bool, bool) {
        let state = self.0.lock().unwrap();
        let row = state.rows.iter().find(|(row_id, _, _)| *row_id == id);
        row.map(|(_, mail, _)| state.lock_of(id, mail))
            .unwrap_or_default()
    }

    /// Sets the row's lock right after the next `lock_states` or
    /// `lock_targets` returns, as another writer racing the caller.
    pub fn change_lock_after_read(&self, id: MailId, locked: bool, locked_remote: bool) {
        self.0.lock().unwrap().change_after_read = Some((id, locked, locked_remote));
    }

    /// Moves the row and stamps it touched right after the next
    /// `reconcile_rows` returns, as a server write racing the
    /// reconciliation.
    pub fn touch_after_read(&self, id: MailId, location: Location, at: DateTime<Utc>) {
        self.0.lock().unwrap().touch_after_read = Some((id, location, at));
    }

    /// Runs `hook` once, right after the next `label_rows` returns, as a
    /// writer racing the label check between its page read and a write.
    pub fn after_label_rows(&self, hook: impl FnOnce(&InMemoryMails) + Send + 'static) {
        self.0.lock().unwrap().after_label_rows = Some(MailsHook(Box::new(hook)));
    }

    /// Fails the next `remember_rejection` once, whatever other calls
    /// come before it.
    pub fn fail_next_remember(&self, error: RepositoryError) {
        self.0.lock().unwrap().fail_next_remember = Some(error);
    }

    /// The row's classifier memory: its `ai_outcome` and `ai_tried_at`.
    /// `None` when the row is not stored.
    pub fn ai_memory(&self, id: MailId) -> Option<(domain::AiOutcome, Option<DateTime<Utc>>)> {
        let state = self.0.lock().unwrap();
        state
            .rows
            .iter()
            .find(|(row, _, _)| *row == id)
            .map(|(_, mail, _)| (mail.ai_outcome, mail.ai_tried_at))
    }

    /// Sets the row's `ai_outcome` and `ai_tried_at`, as an earlier
    /// rejection would have. Panics when the row is not stored.
    pub fn set_ai_memory(
        &self,
        id: MailId,
        outcome: domain::AiOutcome,
        tried_at: Option<DateTime<Utc>>,
    ) {
        self.edit(id, |mail, _| {
            mail.ai_outcome = outcome;
            mail.ai_tried_at = tried_at;
        });
    }

    /// Mutes or unmutes a conversation, without an audit entry.
    pub fn mute(&self, account: AccountId, thread: &str, muted: bool) {
        let key = (account, domain::ThreadId::new(thread).unwrap());
        let mut state = self.0.lock().unwrap();
        if muted {
            state.muted.insert(key);
        } else {
            state.muted.remove(&key);
        }
    }

    /// Mutes a conversation right before the next `insert_unless_muted`, as
    /// a user doing so while Claude reads the mail.
    pub fn mute_before_insert(&self, account: AccountId, thread: &str) {
        let thread = domain::ThreadId::new(thread).unwrap();
        self.0.lock().unwrap().mute_before_insert = Some((account, thread));
    }

    /// Deletes a tag for `correct_tag` only, as a user doing so while
    /// the mailbox answers.
    pub fn delete_tag_before_correction(&self, tag: domain::TagKey) {
        self.0.lock().unwrap().deleted_tags.insert(tag);
    }

    /// What a stored mail is sorted into now.
    pub fn sorting(&self, id: MailId) -> domain::Sorting {
        let state = self.0.lock().unwrap();
        let row = state.rows.iter().find(|(row, _, _)| *row == id);
        state.sorting_of(id, &row.expect("stored").1)
    }

    /// Changes a stored row in place: its insert and its current state.
    pub fn edit(&self, id: MailId, edit: impl FnOnce(&mut NewMail, &mut MailNow)) {
        let mut state = self.0.lock().unwrap();
        let state = &mut *state;
        let (_, mail, _) = state
            .rows
            .iter_mut()
            .find(|(row, _, _)| *row == id)
            .expect("stored");
        edit(mail, state.current.get_mut(&id).expect("stored"));
    }

    /// Deletes a stored row, as the account's removal would.
    pub fn remove(&self, id: MailId) {
        let mut state = self.0.lock().unwrap();
        state.rows.retain(|(row, _, _)| *row != id);
        state.current.remove(&id);
    }

    /// The row's current state, `None` when it is not stored.
    pub fn now(&self, id: MailId) -> Option<MailNow> {
        self.0.lock().unwrap().current.get(&id).cloned()
    }

    /// The stored mails with the result recorded for each, if any.
    pub fn rows(&self) -> Vec<(MailId, NewMail, Option<ActionResult>)> {
        self.0.lock().unwrap().rows.clone()
    }

    /// The audit entries written with the mails, oldest first.
    pub fn audit(&self) -> Vec<AuditEntry> {
        self.0.lock().unwrap().audit.clone()
    }

    /// Every result recorded, also for a row set with `set_pending`.
    pub fn recorded(&self) -> Vec<(MailId, ActionResult)> {
        let state = self.0.lock().unwrap();
        state
            .recorded
            .iter()
            .map(|(id, result, _)| (*id, result.clone()))
            .collect()
    }

    /// The audit entry (or its absence) of every recorded result.
    pub fn recorded_entries(&self) -> Vec<(MailId, Option<AuditEntry>)> {
        let state = self.0.lock().unwrap();
        state
            .recorded
            .iter()
            .map(|(id, _, entry)| (*id, entry.clone()))
            .collect()
    }
}

impl MailsState {
    fn sorting_of(&self, id: MailId, mail: &NewMail) -> domain::Sorting {
        let classified = mail.classification.as_ref().is_some_and(|c| c.is_phishing);
        domain::Sorting {
            category: mail.category.clone(),
            is_phishing: self.phishing.get(&id).copied().unwrap_or(classified),
            correction: self.corrections.get(&id).cloned(),
        }
    }

    /// As the SQLite adapter's: drops the move Claude planned, not the one of
    /// a mute. With `labelled`, its tag is written too.
    fn drop_claude_action(&mut self, id: MailId, labelled: bool) {
        use domain::{ActionOrigin::ClaudeDecision, ActionStatus, PlannedAction};
        let ours = |row: &PendingMail| row.id == id && row.origin == ClaudeDecision;
        if labelled {
            self.pending.retain(|row| !ours(row));
        }
        for row in self.pending.iter_mut().filter(|row| ours(row)) {
            row.action = PlannedAction::None;
        }
        for (row, mail, result) in &mut self.rows {
            if *row == id
                && result.is_none()
                && mail.action_status == Some(ActionStatus::Pending)
                && mail.action_origin == ClaudeDecision
            {
                mail.action = Some(PlannedAction::None);
                if labelled {
                    mail.action_status = Some(ActionStatus::Applied);
                }
            }
        }
    }

    /// As the SQLite adapter's: drops the planned move, stamps the mail.
    fn take(&mut self, id: MailId, at: DateTime<Utc>) -> Option<ports::MoveSubject> {
        for row in &mut self.pending {
            if row.id == id {
                row.action = domain::PlannedAction::None;
            }
        }
        let (_, mail, result) = self.rows.iter_mut().find(|(row, _, _)| *row == id)?;
        if result.is_none() && mail.action_status == Some(domain::ActionStatus::Pending) {
            mail.action = Some(domain::PlannedAction::None);
        }
        let now = self.current.get_mut(&id)?;
        now.moved_at = Some(at);
        Some(ports::MoveSubject {
            id,
            account: mail.meta.account,
            provider_id: now.provider_id.clone(),
            message_key: now.message_key.clone(),
            subject: mail.meta.subject.clone(),
            location: now.location.clone(),
            sent: mail.source == Location::Sent,
            review: now.review.zip(now.review_at),
        })
    }

    fn place(&mut self, id: MailId, done: ports::MoveDone, audit: AuditEntry) {
        if let Some(now) = self.current.get_mut(&id) {
            now.location = done.location;
            now.provider_id = done.provider_id;
            (now.review, now.review_at) = done.review.unzip();
            now.moved_at = Some(done.at);
            now.gone_since = None;
        }
        self.audit.push(audit);
    }

    fn by_account(&self, ids: impl Iterator<Item = i64>) -> Vec<(AccountId, MailId)> {
        let mut mails: Vec<_> = ids
            .filter_map(|id| {
                let row = self.rows.iter().find(|(row, _, _)| row.get() == id)?;
                Some((row.1.meta.account, row.0))
            })
            .collect();
        mails.sort_by_key(|(account, id)| (account.get(), id.get()));
        mails
    }
}

#[async_trait]
impl ports::CorrectionRepository for InMemoryMails {
    async fn correction_subjects(
        &self,
        ids: &[MailId],
    ) -> Result<Vec<ports::CorrectionSubject>, RepositoryError> {
        let mut state = self.0.lock().unwrap();
        if let Some(error) = state.fail_next.take() {
            return Err(error);
        }
        let rows = state
            .rows
            .iter()
            .filter(|(id, _, _)| ids.contains(id) && state.current[id].gone_since.is_none());
        Ok(rows
            .map(|(id, mail, result)| {
                let now = &state.current[id];
                ports::CorrectionSubject {
                    id: *id,
                    account: mail.meta.account,
                    provider_id: now.provider_id.clone(),
                    message_key: now.message_key.clone(),
                    subject: mail.meta.subject.clone(),
                    sent: mail.source == Location::Sent,
                    sorting: state.sorting_of(*id, mail),
                    pending: result.is_none()
                        && mail.action_status == Some(domain::ActionStatus::Pending),
                }
            })
            .collect())
    }

    async fn correct_tag(
        &self,
        id: MailId,
        tag: Option<&domain::TagKey>,
        is_phishing: Option<bool>,
        at: DateTime<Utc>,
        audit: AuditEntry,
    ) -> Result<ports::TagCorrected, RepositoryError> {
        let mut state = self.0.lock().unwrap();
        if let Some(error) = state.fail_next.take() {
            return Err(error);
        }
        let Some((_, mail, _)) = state.rows.iter().find(|(row, _, _)| *row == id) else {
            return Ok(ports::TagCorrected::MailGone);
        };
        if tag.is_some_and(|tag| state.deleted_tags.contains(tag)) {
            return Ok(ports::TagCorrected::TagRefused);
        }
        let before = state.sorting_of(id, mail);
        let Some(after) = before.choose(tag, is_phishing, at) else {
            return Ok(ports::TagCorrected::TagRefused);
        };
        state.drop_claude_action(id, true);
        for (row, mail, _) in &mut state.rows {
            if *row == id {
                mail.category = after.category.clone();
            }
        }
        state.phishing.insert(id, after.is_phishing);
        match &after.correction {
            Some(correction) => state.corrections.insert(id, correction.clone()),
            None => state.corrections.remove(&id),
        };
        state.current.get_mut(&id).expect("stored").touched_at = Some(at);
        let changes = before.changes(&after);
        if !changes.is_empty() {
            state.audit.push(audit.changes(changes));
        }
        Ok(ports::TagCorrected::Over(before))
    }

    async fn flag_phishing(
        &self,
        id: MailId,
        phishing: bool,
        audit: AuditEntry,
    ) -> Result<bool, RepositoryError> {
        let mut state = self.0.lock().unwrap();
        if let Some(error) = state.fail_next.take() {
            return Err(error);
        }
        let row = state.rows.iter().find(|(row, _, _)| *row == id);
        if row.is_none_or(|(_, mail, _)| state.sorting_of(id, mail).is_phishing == phishing) {
            return Ok(false);
        }
        state.phishing.insert(id, phishing);
        state.drop_claude_action(id, false);
        state.audit.push(audit);
        Ok(true)
    }

    async fn confirm_spam(
        &self,
        mails: Vec<(MailId, AuditEntry)>,
        confirmed: bool,
        at: DateTime<Utc>,
    ) -> Result<Vec<MailId>, RepositoryError> {
        use domain::Review::Confirmed;
        let mut state = self.0.lock().unwrap();
        if let Some(error) = state.fail_next.take() {
            return Err(error);
        }
        let mut changed = Vec::new();
        for (id, entry) in mails {
            let row = state.rows.iter().find(|(row, _, _)| *row == id);
            let Some(sent) = row.map(|(_, mail, _)| mail.source == Location::Sent) else {
                continue;
            };
            let now = state.current.get_mut(&id).expect("stored");
            if now.location != Location::Junk
                || now.gone_since.is_some()
                || sent
                || (now.review == Some(Confirmed)) == confirmed
            {
                continue;
            }
            (now.review, now.review_at) = confirmed.then_some((Confirmed, at)).unzip();
            state.drop_claude_action(id, false);
            state.audit.push(entry);
            changed.push(id);
        }
        Ok(changed)
    }

    async fn leave_out(
        &self,
        ids: &[MailId],
        left_out: bool,
        audit: AuditEntry,
    ) -> Result<Vec<MailId>, RepositoryError> {
        let mut state = self.0.lock().unwrap();
        if let Some(error) = state.fail_next.take() {
            return Err(error);
        }
        let asked = state
            .by_account(ids.iter().map(|id| id.get()))
            .into_iter()
            .map(|(_, id)| id)
            .collect::<std::collections::BTreeSet<_>>();
        let mut changed = Vec::new();
        for id in asked {
            let sent = state.current[&id].location == Location::Sent;
            let written = !sent
                && if left_out {
                    state.left_out.insert(id)
                } else {
                    state.left_out.remove(&id)
                };
            if written {
                state.audit.push(audit.clone().resource_id(id.to_string()));
                changed.push(id);
            }
        }
        Ok(changed)
    }

    async fn settle(
        &self,
        ids: &[MailId],
        settled: bool,
        audit: AuditEntry,
    ) -> Result<Vec<MailId>, RepositoryError> {
        let mut state = self.0.lock().unwrap();
        if let Some(error) = state.fail_next.take() {
            return Err(error);
        }
        // The earlier mails of the conversation are the SQL's matter.
        let named: std::collections::BTreeSet<MailId> = state
            .by_account(ids.iter().map(|id| id.get()))
            .into_iter()
            .map(|(_, id)| id)
            .collect();
        let mut changed = Vec::new();
        for id in named {
            let written = if settled {
                state.settled.insert(id)
            } else {
                state.settled.remove(&id)
            };
            if written {
                state.audit.push(audit.clone().resource_id(id.to_string()));
                changed.push(id);
            }
        }
        Ok(changed)
    }
}

#[async_trait]
impl ports::MoveRepository for InMemoryMails {
    async fn create(
        &self,
        job: domain::JobId,
        to: domain::UserMove,
        mails: &[MailId],
        trusted: Option<&TrustedPattern>,
    ) -> Result<Vec<(AccountId, MailId)>, RepositoryError> {
        let mut state = self.0.lock().unwrap();
        if let Some(error) = state.fail_next.take() {
            return Err(error);
        }
        let stored = state.by_account(mails.iter().map(|id| id.get()));
        let row = MoveJobRow {
            to,
            undone: false,
            trusted: trusted.map(|pattern| pattern.as_str().to_owned()),
            mails: stored
                .iter()
                .map(|(_, id)| (id.get(), ("waiting", None)))
                .collect(),
        };
        state.move_jobs.insert(job, row);
        Ok(stored)
    }

    async fn trust_subject(
        &self,
        id: MailId,
    ) -> Result<Option<ports::TrustSubject>, RepositoryError> {
        let mut state = self.0.lock().unwrap();
        if let Some(error) = state.fail_next.take() {
            return Err(error);
        }
        let row = state.rows.iter().find(|(row, _, _)| *row == id);
        Ok(row.map(|(_, mail, _)| {
            let now = &state.current[&id];
            ports::TrustSubject {
                account: mail.meta.account,
                sender: mail.meta.sender.clone(),
                authenticated: mail.meta.dmarc_passed,
                phishing: state.sorting_of(id, mail).is_phishing,
                sent: mail.source == Location::Sent,
                in_junk: now.location == Location::Junk && now.gone_since.is_none(),
            }
        }))
    }

    async fn rescuable(&self, pattern: &TrustedPattern) -> Result<Vec<MailId>, RepositoryError> {
        let state = self.0.lock().unwrap();
        let rows = state.rows.iter().filter(|(id, mail, _)| {
            let now = &state.current[id];
            mail.meta
                .sender
                .as_ref()
                .is_some_and(|from| pattern.matches(from))
                && mail.meta.dmarc_passed
                && !state.sorting_of(*id, mail).is_phishing
                && now.location == Location::Junk
                && now.review.is_none()
                && now.gone_since.is_none()
                && mail.source != Location::Sent
                && !state.lock_of(*id, mail).0
        });
        Ok(rows.map(|(id, _, _)| *id).collect())
    }

    async fn trusted_by(&self, job: domain::JobId) -> Result<Option<String>, RepositoryError> {
        let state = self.0.lock().unwrap();
        let row = state.move_jobs.get(&job).filter(|row| !row.undone);
        Ok(row.and_then(|row| row.trusted.clone()))
    }

    async fn archivable_from(
        &self,
        sender: &domain::EmailAddress,
    ) -> Result<Vec<MailId>, RepositoryError> {
        let state = self.0.lock().unwrap();
        let rows = state.rows.iter().filter(|(id, mail, _)| {
            let now = &state.current[id];
            mail.meta
                .sender
                .as_ref()
                .is_some_and(|from| from.as_str().eq_ignore_ascii_case(sender.as_str()))
                && now.location == Location::Inbox
                && now.gone_since.is_none()
                && mail.source != Location::Sent
                && !state.lock_of(*id, mail).0
        });
        Ok(rows.map(|(id, _, _)| *id).collect())
    }

    async fn archivable_in(
        &self,
        account: AccountId,
        thread: &domain::ThreadId,
    ) -> Result<Vec<MailId>, RepositoryError> {
        let state = self.0.lock().unwrap();
        let rows = state.rows.iter().filter(|(id, mail, _)| {
            let now = &state.current[id];
            mail.meta.account == account
                && mail.meta.thread.as_ref() == Some(thread)
                && now.location == Location::Inbox
                && now.gone_since.is_none()
                && mail.source != Location::Sent
                && !state.lock_of(*id, mail).0
        });
        Ok(rows.map(|(id, _, _)| *id).collect())
    }

    async fn begin(
        &self,
        job: domain::JobId,
        id: MailId,
        at: DateTime<Utc>,
    ) -> Result<Option<ports::MoveSubject>, RepositoryError> {
        let mut state = self.0.lock().unwrap();
        if let Some(error) = state.fail_next.take() {
            return Err(error);
        }
        let row = state.move_jobs.get_mut(&job);
        match row.and_then(|row| row.mails.get_mut(&id.get())) {
            Some((mail, _)) if *mail == "waiting" => *mail = "moving",
            _ => return Ok(None),
        }
        Ok(state.take(id, at))
    }

    async fn missed(
        &self,
        job: domain::JobId,
        id: MailId,
        how: ports::MoveMissed,
    ) -> Result<(), RepositoryError> {
        let mut state = self.0.lock().unwrap();
        if let Some(row) = state.move_jobs.get_mut(&job) {
            let how = match how {
                ports::MoveMissed::Skipped => "skipped",
                ports::MoveMissed::Failed => "failed",
            };
            row.mails.insert(id.get(), (how, None));
        }
        Ok(())
    }

    async fn moved(
        &self,
        job: domain::JobId,
        id: MailId,
        origin: ports::MoveOrigin,
        done: ports::MoveDone,
        audit: AuditEntry,
    ) -> Result<(), RepositoryError> {
        let mut state = self.0.lock().unwrap();
        state.check_unique(id, &done.provider_id)?;
        if let Some(row) = state.move_jobs.get_mut(&job) {
            row.mails.insert(id.get(), ("moved", Some(origin)));
        }
        state.place(id, done, audit);
        Ok(())
    }

    async fn open_undo(
        &self,
        job: domain::JobId,
        _at: DateTime<Utc>,
    ) -> Result<ports::UndoOpened, RepositoryError> {
        let mut state = self.0.lock().unwrap();
        let Some(row) = state.move_jobs.get_mut(&job) else {
            return Ok(ports::UndoOpened::Unknown);
        };
        if std::mem::replace(&mut row.undone, true) {
            return Ok(ports::UndoOpened::AlreadyUndone);
        }
        let mut taken = Vec::new();
        for (id, (mail, _)) in &mut row.mails {
            match *mail {
                "waiting" => *mail = "dropped",
                "moving" | "moved" => taken.push(*id),
                _ => {}
            }
        }
        Ok(ports::UndoOpened::Opened(
            state.by_account(taken.into_iter()),
        ))
    }

    async fn begin_undo(
        &self,
        job: domain::JobId,
        id: MailId,
        at: DateTime<Utc>,
    ) -> Result<Option<(ports::MoveSubject, domain::UserMove, ports::MoveOrigin)>, RepositoryError>
    {
        let mut state = self.0.lock().unwrap();
        let Some(row) = state.move_jobs.get(&job) else {
            return Ok(None);
        };
        let to = row.to;
        let Some(("moved", Some(origin))) = row.mails.get(&id.get()).cloned() else {
            return Ok(None);
        };
        Ok(state.take(id, at).map(|subject| (subject, to, origin)))
    }

    async fn undone(
        &self,
        job: domain::JobId,
        id: MailId,
        done: ports::MoveDone,
        audit: AuditEntry,
    ) -> Result<(), RepositoryError> {
        let mut state = self.0.lock().unwrap();
        state.check_unique(id, &done.provider_id)?;
        if let Some(row) = state.move_jobs.get_mut(&job)
            && let Some((mail, _)) = row.mails.get_mut(&id.get())
        {
            *mail = "undone";
        }
        state.place(id, done, audit);
        Ok(())
    }
}

#[async_trait]
impl MailRepository for InMemoryMails {
    async fn exists(
        &self,
        account: AccountId,
        id: &ProviderMailId,
    ) -> Result<bool, RepositoryError> {
        let mut state = self.0.lock().unwrap();
        if let Some(error) = state.fail_next.take() {
            return Err(error);
        }
        Ok(state.holder(account, id).is_some())
    }

    async fn known(
        &self,
        account: AccountId,
        ids: &[ProviderMailId],
    ) -> Result<std::collections::HashSet<ProviderMailId>, RepositoryError> {
        let mut state = self.0.lock().unwrap();
        if let Some(error) = state.fail_next.take() {
            return Err(error);
        }
        Ok(state
            .rows
            .iter()
            .filter(|(_, mail, _)| mail.meta.account == account)
            // The current id: a move or a repair may have changed it.
            .map(|(id, _, _)| &state.current[id].provider_id)
            .filter(|id| ids.contains(id))
            .cloned()
            .collect())
    }

    async fn pending(
        &self,
        account: AccountId,
        now: DateTime<Utc>,
    ) -> Result<Vec<PendingMail>, RepositoryError> {
        let mut state = self.0.lock().unwrap();
        if let Some(error) = state.fail_next.take() {
            return Err(error);
        }
        let mut pending = Vec::new();
        for (id, mail, result) in &state.rows {
            if mail.meta.account != account
                || result.is_some()
                || mail.action_status != Some(domain::ActionStatus::Pending)
            {
                continue;
            }
            let category = match &mail.category {
                Some(domain::Category::Tag(category)) => Some(category.clone()),
                _ if mail.action_origin == domain::ActionOrigin::Mute => None,
                _ => continue,
            };
            let Some(action) = mail.action else { continue };
            let row = &state.current[id];
            pending.push(PendingMail {
                id: *id,
                provider_id: row.provider_id.clone(),
                message_key: row.message_key.clone(),
                location: row.location.clone(),
                category,
                action,
                subject: mail.meta.subject.clone(),
                model: mail.usage.as_ref().and_then(|u| u.model.clone()),
                attempts: 0,
                locked: state.lock_of(*id, mail).0,
                origin: mail.action_origin,
                muted: state.is_muted(mail),
            });
        }
        for set in &state.pending {
            match pending.iter_mut().find(|p| p.id == set.id) {
                Some(slot) => *slot = set.clone(),
                None => pending.push(set.clone()),
            }
        }
        for mail in &mut pending {
            if let Some((attempts, _)) = state.deferred.get(&mail.id) {
                mail.attempts = *attempts;
            }
        }
        pending.retain(|mail| {
            state
                .deferred
                .get(&mail.id)
                .is_none_or(|(_, retry_at)| *retry_at <= now)
        });
        Ok(pending)
    }

    async fn pending_mail(&self, id: MailId) -> Result<Option<PendingMail>, RepositoryError> {
        let account = {
            let state = self.0.lock().unwrap();
            let row = state.rows.iter().find(|(row, _, _)| *row == id);
            row.map(|(_, mail, _)| mail.meta.account)
        };
        let all = self
            .pending(
                account.unwrap_or(AccountId::new(0)),
                DateTime::<Utc>::MAX_UTC,
            )
            .await?;
        Ok(all.into_iter().find(|mail| mail.id == id))
    }

    async fn defer_action(
        &self,
        id: MailId,
        attempts: u32,
        retry_at: DateTime<Utc>,
    ) -> Result<(), RecordError> {
        let mut state = self.0.lock().unwrap();
        if let Some(error) = state.fail_next.take() {
            return Err(RecordError::Repository(error));
        }
        let pending = state.pending.iter().any(|p| p.id == id)
            || state.rows.iter().any(|(row, mail, result)| {
                *row == id
                    && result.is_none()
                    && mail.action_status == Some(domain::ActionStatus::Pending)
            });
        if state.vanish_on_record || !pending {
            return Err(RecordError::NotFound);
        }
        state.deferred.insert(id, (attempts, retry_at));
        Ok(())
    }

    async fn insert(
        &self,
        mail: NewMail,
        audit: Option<AuditEntry>,
    ) -> Result<Inserted, RepositoryError> {
        let mut state = self.0.lock().unwrap();
        if let Some(error) = state.fail_next.take() {
            return Err(error);
        }
        if state.gone.contains(&mail.meta.account) {
            return Ok(Inserted::AccountGone);
        }
        if state.already_known_on_insert {
            return Ok(Inserted::AlreadyKnown);
        }
        if state
            .holder(mail.meta.account, &mail.meta.provider_id)
            .is_some()
        {
            return Ok(Inserted::AlreadyKnown);
        }
        state.next_id += 1;
        let id = MailId::new(state.next_id);
        if let Some(entry) = audit {
            state.audit.push(entry.resource_id(id.to_string()));
        }
        state.current.insert(
            id,
            MailNow {
                location: mail.meta.location.clone(),
                is_read: mail.meta.is_read,
                provider_id: mail.meta.provider_id.clone(),
                message_key: mail.message_key.clone(),
                review: None,
                review_at: None,
                gone_since: None,
                touched_at: None,
                moved_at: None,
                read_set_at: None,
                read_asked_at: None,
            },
        );
        state.rows.push((id, mail, None));
        Ok(Inserted::Stored(id))
    }

    async fn insert_unless_muted(
        &self,
        mail: NewMail,
        audit: Option<AuditEntry>,
    ) -> Result<Option<Inserted>, RepositoryError> {
        {
            let mut state = self.0.lock().unwrap();
            if let Some(muted) = state.mute_before_insert.take() {
                state.muted.insert(muted);
            }
            if state.is_muted(&mail) {
                return Ok(None);
            }
        }
        self.insert(mail, audit).await.map(Some)
    }

    async fn conversation(
        &self,
        id: MailId,
    ) -> Result<Option<ports::MailConversation>, RepositoryError> {
        let state = self.0.lock().unwrap();
        let row = state.rows.iter().find(|(row, _, _)| *row == id);
        Ok(row.map(|(_, mail, _)| ports::MailConversation {
            account: mail.meta.account,
            thread: mail.meta.thread.clone(),
            subject: mail.meta.subject.clone(),
        }))
    }

    async fn is_muted(
        &self,
        account: AccountId,
        thread: &domain::ThreadId,
    ) -> Result<bool, RepositoryError> {
        let state = self.0.lock().unwrap();
        Ok(state.muted.contains(&(account, thread.clone())))
    }

    async fn set_muted(
        &self,
        account: AccountId,
        thread: &domain::ThreadId,
        muted: bool,
        _at: DateTime<Utc>,
        audit: AuditEntry,
    ) -> Result<bool, RepositoryError> {
        let mut state = self.0.lock().unwrap();
        if let Some(error) = state.fail_next.take() {
            return Err(error);
        }
        let key = (account, thread.clone());
        let changed = if muted {
            state.muted.insert(key)
        } else {
            state.muted.remove(&key)
        };
        if changed {
            state.audit.push(audit);
        }
        Ok(changed)
    }

    async fn record_action(
        &self,
        id: MailId,
        result: ActionResult,
        audit: Option<AuditEntry>,
    ) -> Result<(), RecordError> {
        let mut state = self.0.lock().unwrap();
        if let Some(error) = state.fail_next.take() {
            return Err(RecordError::Repository(error));
        }
        if state.vanish_on_record {
            return Err(RecordError::NotFound);
        }
        state
            .check_unique(id, &result.provider_id)
            .map_err(RecordError::Repository)?;
        let listed = state.pending.iter().any(|p| p.id == id);
        state.pending.retain(|p| p.id != id);
        match state.rows.iter_mut().find(|(row_id, _, _)| *row_id == id) {
            Some(row) => row.2 = Some(result.clone()),
            None if listed => {}
            None => return Err(RecordError::NotFound),
        }
        if let Some(now) = state.current.get_mut(&id) {
            now.location = result.location.clone();
            now.provider_id = result.provider_id.clone();
            if result.review.is_some() {
                (now.review, now.review_at) = (result.review, Some(result.at));
            }
            now.touched_at = Some(result.at);
        }
        state.recorded.push((id, result, audit.clone()));
        if let Some(entry) = audit {
            state.audit.push(entry);
        }
        Ok(())
    }

    async fn lock_states(
        &self,
        account: AccountId,
        box_ids: &[ProviderMailId],
    ) -> Result<Vec<ports::LockState>, RepositoryError> {
        let mut state = self.0.lock().unwrap();
        if let Some(error) = state.fail_next.take() {
            return Err(error);
        }
        let mut states = Vec::new();
        for (id, mail, _) in &state.rows {
            if mail.meta.account != account {
                continue;
            }
            let Some(row) = state.lock_state(*id, mail) else {
                continue;
            };
            let trash = state.current[id].location == domain::Location::Trash;
            let listed = row.locked || row.locked_remote || box_ids.contains(&row.provider_id);
            if row.locked != row.locked_remote || (listed && !trash) {
                states.push(row);
            }
        }
        if let Some((id, locked, locked_remote)) = state.change_after_read.take() {
            state.locks.insert(id, (locked, locked_remote));
        }
        Ok(states)
    }

    async fn lock_targets(&self, ids: &[MailId]) -> Result<Vec<ports::LockState>, RepositoryError> {
        let mut state = self.0.lock().unwrap();
        if let Some(error) = state.fail_next.take() {
            return Err(error);
        }
        let rows = state.rows.iter().filter(|(id, _, _)| ids.contains(id));
        let found = rows
            .filter_map(|(id, mail, _)| state.lock_state(*id, mail))
            .collect();
        if let Some((id, locked, locked_remote)) = state.change_after_read.take() {
            state.locks.insert(id, (locked, locked_remote));
        }
        Ok(found)
    }

    async fn set_locks(
        &self,
        mails: Vec<(MailId, AuditEntry)>,
        locked: bool,
        at: DateTime<Utc>,
    ) -> Result<u64, RepositoryError> {
        let mut state = self.0.lock().unwrap();
        if let Some(error) = state.fail_next.take() {
            return Err(error);
        }
        let mut changed = 0;
        for (id, entry) in mails {
            let row = state.rows.iter().find(|(row_id, _, _)| *row_id == id);
            let row = row.and_then(|(_, mail, _)| state.lock_state(id, mail));
            if row.is_none_or(|row| row.locked == locked) {
                continue;
            }
            state.locks.insert(id, (locked, !locked));
            state.lock_changed.insert(id, at);
            state.lock_tries.remove(&id);
            state.audit.push(entry);
            changed += 1;
        }
        Ok(changed)
    }

    async fn lock_sent(
        &self,
        id: MailId,
        locked: bool,
        at: DateTime<Utc>,
    ) -> Result<(), RepositoryError> {
        let mut state = self.0.lock().unwrap();
        if let Some(error) = state.fail_next.take() {
            return Err(error);
        }
        let row = state.rows.iter().find(|(row_id, _, _)| *row_id == id);
        if let Some(ours) = row.map(|(_, mail, _)| state.lock_of(id, mail).0) {
            state.locks.insert(id, (ours, locked));
            state.lock_changed.insert(id, at);
            state.lock_tries.remove(&id);
        }
        Ok(())
    }

    async fn mirror_lock(
        &self,
        id: MailId,
        expected: (bool, bool),
        locked: bool,
        locked_remote: bool,
        audit: Option<AuditEntry>,
    ) -> Result<bool, RepositoryError> {
        let mut state = self.0.lock().unwrap();
        if let Some(error) = state.fail_next.take() {
            return Err(error);
        }
        let current = state
            .rows
            .iter()
            .find(|(row_id, _, _)| *row_id == id)
            .map(|(_, mail, _)| state.lock_of(id, mail));
        if current != Some(expected) {
            return Ok(false);
        }
        state.locks.insert(id, (locked, locked_remote));
        state.lock_tries.remove(&id);
        if let Some(entry) = audit {
            state.audit.push(entry);
        }
        Ok(true)
    }

    async fn lock_refused(&self, id: MailId, tries: u32) -> Result<(), RepositoryError> {
        self.0.lock().unwrap().lock_tries.insert(id, tries);
        Ok(())
    }

    async fn reconcile_rows(
        &self,
        account: AccountId,
        since: DateTime<Utc>,
        listed: &[ProviderMailId],
    ) -> Result<Vec<ReconcileRow>, RepositoryError> {
        let mut state = self.0.lock().unwrap();
        if let Some(error) = state.fail_next.take() {
            return Err(error);
        }
        let mut rows = Vec::new();
        for (id, mail, result) in &state.rows {
            let now = &state.current[id];
            let pending =
                result.is_none() && mail.action_status == Some(domain::ActionStatus::Pending);
            let in_window = matches!(now.location, Location::Inbox | Location::Junk)
                && mail.meta.received_at >= since
                && now.gone_since.is_none();
            if mail.meta.account != account
                || pending
                || !(in_window || listed.contains(&now.provider_id))
            {
                continue;
            }
            rows.push(ReconcileRow {
                id: *id,
                stored: domain::Stored {
                    provider_id: now.provider_id.clone(),
                    message_key: now.message_key.clone(),
                    location: now.location.clone(),
                    is_read: now.is_read,
                    received_at: mail.meta.received_at,
                    gone_since: now.gone_since,
                },
                subject: mail.meta.subject.clone(),
                touched_at: now.touched_at,
            });
        }
        rows.sort_by_key(|r| std::cmp::Reverse((r.stored.received_at, r.id.get())));
        if let Some((id, location, at)) = state.touch_after_read.take()
            && let Some(now) = state.current.get_mut(&id)
        {
            now.location = location;
            now.touched_at = Some(at);
        }
        Ok(rows)
    }

    async fn inventory_rows(
        &self,
        account: AccountId,
        after: Option<MailId>,
        limit: usize,
    ) -> Result<Vec<ReconcileRow>, RepositoryError> {
        let mut state = self.0.lock().unwrap();
        if let Some(error) = state.fail_next.take() {
            return Err(error);
        }
        let mut rows = Vec::new();
        for (id, mail, result) in &state.rows {
            let now = &state.current[id];
            let pending =
                result.is_none() && mail.action_status == Some(domain::ActionStatus::Pending);
            if mail.meta.account != account
                || pending
                || after.is_some_and(|after| id.get() <= after.get())
            {
                continue;
            }
            rows.push(ReconcileRow {
                id: *id,
                stored: domain::Stored {
                    provider_id: now.provider_id.clone(),
                    message_key: now.message_key.clone(),
                    location: now.location.clone(),
                    is_read: now.is_read,
                    received_at: mail.meta.received_at,
                    gone_since: now.gone_since,
                },
                subject: mail.meta.subject.clone(),
                touched_at: now.touched_at,
            });
        }
        rows.sort_by_key(|r| r.id.get());
        rows.truncate(limit);
        Ok(rows)
    }

    async fn label_rows(
        &self,
        account: AccountId,
        since: Option<DateTime<Utc>>,
        after: Option<MailId>,
        up_to: MailId,
        limit: usize,
    ) -> Result<Vec<ports::LabelRow>, RepositoryError> {
        let mut state = self.0.lock().unwrap();
        if let Some(error) = state.fail_next.take() {
            return Err(error);
        }
        let mut rows = Vec::new();
        for (id, mail, result) in &state.rows {
            let now = &state.current[id];
            let pending =
                result.is_none() && mail.action_status == Some(domain::ActionStatus::Pending);
            if mail.meta.account != account
                || pending
                || now.gone_since.is_some()
                || now.location == Location::Trash
                || mail.source == Location::Sent
                || since.is_some_and(|since| mail.meta.received_at < since)
                || after.is_some_and(|after| id.get() <= after.get())
                || id.get() > up_to.get()
            {
                continue;
            }
            rows.push(ports::LabelRow {
                id: *id,
                provider_id: now.provider_id.clone(),
                message_key: now.message_key.clone(),
                location: now.location.clone(),
                category: mail.category.clone(),
                subject: mail.meta.subject.clone(),
                ai_outcome: Some(mail.ai_outcome),
                ai_tried_at: mail.ai_tried_at,
                received_at: mail.meta.received_at,
                muted: state.is_muted(mail),
            });
        }
        rows.sort_by_key(|r| r.id.get());
        rows.truncate(limit);
        let hook = state.after_label_rows.take();
        drop(state);
        if let Some(MailsHook(hook)) = hook {
            hook(self);
        }
        Ok(rows)
    }

    async fn last_id(&self, account: AccountId) -> Result<Option<MailId>, RepositoryError> {
        let mut state = self.0.lock().unwrap();
        if let Some(error) = state.fail_next.take() {
            return Err(error);
        }
        Ok(state
            .rows
            .iter()
            .filter(|(_, mail, _)| mail.meta.account == account)
            .map(|(id, _, _)| *id)
            .max_by_key(|id| id.get()))
    }

    async fn read_targets(
        &self,
        ids: &[MailId],
    ) -> Result<Vec<ports::ReadTarget>, RepositoryError> {
        let mut state = self.0.lock().unwrap();
        if let Some(error) = state.fail_next.take() {
            return Err(error);
        }
        let rows = state.rows.iter().filter(|(id, _, _)| ids.contains(id));
        Ok(rows
            .map(|(id, mail, _)| {
                let now = &state.current[id];
                ports::ReadTarget {
                    id: *id,
                    account: mail.meta.account,
                    provider_id: now.provider_id.clone(),
                    message_key: now.message_key.clone(),
                    subject: mail.meta.subject.clone(),
                    is_read: now.is_read,
                    read_asked_at: now.read_asked_at,
                }
            })
            .collect())
    }

    async fn set_read(
        &self,
        id: MailId,
        read: bool,
        asked_at: DateTime<Utc>,
        at: DateTime<Utc>,
        audit: AuditEntry,
    ) -> Result<bool, RepositoryError> {
        let mut state = self.0.lock().unwrap();
        if let Some(error) = state.fail_next.take() {
            return Err(error);
        }
        let Some(now) = state.current.get_mut(&id) else {
            return Ok(false);
        };
        let changed = now.is_read != Some(read);
        now.is_read = Some(read);
        now.read_set_at = Some(at);
        now.read_asked_at = Some(asked_at);
        if changed {
            state.audit.push(audit);
        }
        Ok(changed)
    }

    async fn label_target(
        &self,
        id: MailId,
    ) -> Result<Option<ports::LabelTarget>, RepositoryError> {
        let mut state = self.0.lock().unwrap();
        if let Some(error) = state.fail_next.take() {
            return Err(error);
        }
        let Some((_, mail, result)) = state.rows.iter().find(|(row, _, _)| *row == id) else {
            return Ok(None);
        };
        let now = &state.current[&id];
        Ok(Some(ports::LabelTarget {
            provider_id: now.provider_id.clone(),
            location: now.location.clone(),
            category: mail.category.clone(),
            gone: now.gone_since.is_some(),
            pending: result.is_none() && mail.action_status == Some(domain::ActionStatus::Pending),
            muted: state.is_muted(mail),
            touched_at: now.touched_at,
        }))
    }

    async fn adopt_category(
        &self,
        id: MailId,
        expected: Option<domain::Category>,
        key: domain::TagKey,
        audit: Option<AuditEntry>,
    ) -> Result<bool, RepositoryError> {
        let mut state = self.0.lock().unwrap();
        if let Some(error) = state.fail_next.take() {
            return Err(error);
        }
        let Some((_, mail, _)) = state.rows.iter_mut().find(|(row_id, _, _)| *row_id == id) else {
            return Ok(false);
        };
        if mail.category != expected {
            return Ok(false);
        }
        if expected.is_none() {
            mail.ai_outcome = domain::AiOutcome::Adopted;
        }
        mail.category = Some(domain::Category::Tag(key));
        state.corrections.remove(&id);
        if let Some(entry) = audit {
            state.audit.push(entry);
        }
        Ok(true)
    }

    async fn store_classification(
        &self,
        id: MailId,
        answer: ports::StoredClassification,
        audit: Option<AuditEntry>,
    ) -> Result<bool, RepositoryError> {
        let mut state = self.0.lock().unwrap();
        if let Some(error) = state.fail_next.take() {
            return Err(error);
        }
        let row = state.rows.iter().find(|(row_id, _, _)| *row_id == id);
        let flagged = row.is_some_and(|(_, mail, _)| state.sorting_of(id, mail).is_phishing);
        if flagged {
            state.phishing.insert(id, true);
        }
        let Some((_, mail, _)) = state.rows.iter_mut().find(|(row_id, _, _)| *row_id == id) else {
            return Ok(false);
        };
        if mail.category.is_some() {
            return Ok(false);
        }
        let (input, output) = mail
            .usage
            .as_ref()
            .map_or((0, 0), |u| (u.input_tokens, u.output_tokens));
        mail.category = Some(answer.category);
        mail.classification = answer.classification;
        mail.classified_at = Some(answer.classified_at);
        mail.usage = answer.usage.map(|mut usage| {
            usage.input_tokens += input;
            usage.output_tokens += output;
            usage
        });
        mail.ai_outcome = answer.ai_outcome;
        state.corrections.remove(&id);
        // As the SQLite adapter's: a flag already set stays.
        if !flagged {
            state.phishing.remove(&id);
        }
        if let Some(entry) = audit {
            state.audit.push(entry);
        }
        Ok(true)
    }

    /// As the SQLite adapter, but a row without usage that gains tokens
    /// takes `usage`'s billing (a `StoredUsage` cannot hold tokens
    /// without one); the model is never written.
    async fn remember_rejection(
        &self,
        id: MailId,
        outcome: domain::AiOutcome,
        at: DateTime<Utc>,
        usage: Option<ports::StoredUsage>,
    ) -> Result<bool, RepositoryError> {
        debug_assert!(
            matches!(
                outcome,
                domain::AiOutcome::Rejected | domain::AiOutcome::Failed
            ),
            "remember_rejection takes Rejected or Failed, got {outcome:?}"
        );
        let mut state = self.0.lock().unwrap();
        if let Some(error) = state.fail_next_remember.take() {
            return Err(error);
        }
        if let Some(error) = state.fail_next.take() {
            return Err(error);
        }
        let Some((_, mail, _)) = state.rows.iter_mut().find(|(row_id, _, _)| *row_id == id) else {
            return Ok(false);
        };
        if mail.category.is_some() {
            return Ok(false);
        }
        mail.ai_outcome = outcome;
        mail.ai_tried_at = Some(at);
        if let Some(added) = usage {
            match mail.usage.as_mut() {
                Some(stored) => {
                    stored.input_tokens += added.input_tokens;
                    stored.output_tokens += added.output_tokens;
                }
                None => {
                    mail.usage = Some(ports::StoredUsage {
                        model: None,
                        ..added
                    });
                }
            }
        }
        Ok(true)
    }

    async fn reconcile(
        &self,
        id: MailId,
        expected: &domain::Stored,
        update: &domain::MailUpdate,
        reconcile_from: DateTime<Utc>,
        at: DateTime<Utc>,
        audit: Option<AuditEntry>,
    ) -> Result<bool, RepositoryError> {
        let mut state = self.0.lock().unwrap();
        if let Some(error) = state.fail_next.take() {
            return Err(error);
        }
        let pending = state.rows.iter().any(|(row_id, mail, result)| {
            *row_id == id
                && result.is_none()
                && mail.action_status == Some(domain::ActionStatus::Pending)
        });
        let Some(now) = state.current.get(&id) else {
            return Ok(false);
        };
        if pending
            || now.location != expected.location
            || now.provider_id != expected.provider_id
            || now.is_read != expected.is_read
            || now
                .touched_at
                .max(now.moved_at)
                .is_some_and(|t| t >= reconcile_from)
            || (update.is_read.is_some() && now.read_set_at.is_some_and(|t| t >= reconcile_from))
        {
            return Ok(false);
        }
        if let Some(provider_id) = &update.provider_id {
            state.check_unique(id, provider_id)?;
        }
        let now = state.current.get_mut(&id).expect("read above");
        if let Some(location) = &update.location {
            now.location = location.clone();
        }
        if let Some(is_read) = update.is_read {
            now.is_read = Some(is_read);
        }
        if let Some(provider_id) = &update.provider_id {
            now.provider_id = provider_id.clone();
        }
        if let Some(key) = &update.message_key {
            now.message_key = Some(key.clone());
        }
        if let Some(review) = update.review {
            now.review = Some(review);
        }
        match update.gone {
            Some(true) => now.gone_since = Some(at),
            Some(false) => now.gone_since = None,
            None => {}
        }
        if let Some(entry) = audit {
            state.audit.push(entry);
        }
        Ok(true)
    }

    async fn prune(
        &self,
        id: MailId,
        expected_gone_since: DateTime<Utc>,
        reconcile_from: DateTime<Utc>,
        audit: AuditEntry,
    ) -> Result<bool, RepositoryError> {
        let mut state = self.0.lock().unwrap();
        if let Some(error) = state.fail_next.take() {
            return Err(error);
        }
        let Some(index) = state.rows.iter().position(|(row_id, _, _)| *row_id == id) else {
            return Ok(false);
        };
        let (_, mail, result) = &state.rows[index];
        let pending = result.is_none() && mail.action_status == Some(domain::ActionStatus::Pending);
        let account = mail.meta.account;
        let now = &state.current[&id];
        if pending
            || now.gone_since != Some(expected_gone_since)
            || now
                .touched_at
                .max(now.moved_at)
                .is_some_and(|t| t >= reconcile_from)
        {
            return Ok(false);
        }
        state.rows.remove(index);
        state.current.remove(&id);
        state.locks.remove(&id);
        state.audit.push(audit);
        *state.totals.lock().unwrap().entry(account).or_default() += 1;
        Ok(true)
    }

    async fn repair_received_at(
        &self,
        id: MailId,
        received_at: DateTime<Utc>,
        floor: DateTime<Utc>,
        ceiling: DateTime<Utc>,
    ) -> Result<bool, RepositoryError> {
        let mut state = self.0.lock().unwrap();
        if let Some(error) = state.fail_next.take() {
            return Err(error);
        }
        state.repair_bounds.push((floor, ceiling));
        if state.refuse_repairs {
            return Ok(false);
        }
        match state.rows.iter_mut().find(|(row_id, _, _)| *row_id == id) {
            Some((_, mail, _))
                if mail.meta.received_at < floor || mail.meta.received_at > ceiling =>
            {
                mail.meta.received_at = received_at;
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    async fn mark_gone(
        &self,
        id: MailId,
        at: DateTime<Utc>,
        expected_locked: (bool, bool),
    ) -> Result<bool, RepositoryError> {
        let mut state = self.0.lock().unwrap();
        if let Some(error) = state.fail_next.take() {
            return Err(error);
        }
        let lock = state
            .rows
            .iter()
            .find(|(row_id, _, _)| *row_id == id)
            .map(|(_, mail, _)| state.lock_of(id, mail));
        if lock != Some(expected_locked) {
            return Ok(false);
        }
        match state.current.get_mut(&id) {
            Some(now) if now.gone_since.is_none() => {
                now.gone_since = Some(at);
                Ok(true)
            }
            _ => Ok(false),
        }
    }
}

/// The spam policy of the tests that build a `Deps` and never decide:
/// threshold 90, nothing archived, known senders protected.
pub fn spam_policy() -> domain::SpamPolicy {
    domain::SpamPolicy {
        threshold: domain::SpamConfidence::new(90).unwrap(),
        archive: Default::default(),
        protect_known_senders: true,
    }
}

/// An invented classifier identity, for `Deps` literals.
pub fn classifier_identity() -> domain::ClassifierIdentity {
    domain::ClassifierIdentity {
        engine: domain::ClassifierEngine::Api,
        model: "invented-model".to_owned(),
        effort: Some("low".to_owned()),
    }
}

#[derive(Debug)]
struct AccountRow {
    account: domain::Account,
    credentials: Option<String>,
    removing: bool,
    mails: u64,
    undecryptable: bool,
}

#[derive(Debug, Default)]
struct AccountsState {
    /// Ids come from this counter and are never reused, like SQLite's
    /// `AUTOINCREMENT`.
    last_id: i64,
    rows: Vec<AccountRow>,
    audit: Vec<AuditEntry>,
    fail_next: Option<RepositoryError>,
    /// `(limit, deleted)` of each `delete_mails`, in order.
    deletions: Vec<(u32, u64)>,
    /// How many times `record_sync` was called.
    record_syncs: usize,
}

impl AccountsState {
    fn take_failure(&mut self) -> Result<(), RepositoryError> {
        self.fail_next.take().map_or(Ok(()), Err)
    }

    fn row(&mut self, id: AccountId) -> Option<&mut AccountRow> {
        self.rows.iter_mut().find(|r| r.account.id == id)
    }
}

/// An in-memory [`ports::AccountRepository`] with the rules of the SQLite
/// one: ids never reused, the `removing` flag, audit written with the
/// change. Mails are a count per account.
#[derive(Debug, Default)]
pub struct InMemoryAccounts(Mutex<AccountsState>);

impl InMemoryAccounts {
    pub fn new() -> std::sync::Arc<InMemoryAccounts> {
        std::sync::Arc::new(InMemoryAccounts::default())
    }

    /// Makes the next call, whichever it is, fail with `error`.
    pub fn fail_next(&self, error: RepositoryError) {
        self.0.lock().unwrap().fail_next = Some(error);
    }

    /// Sets the number of mails of an account.
    pub fn set_mails(&self, id: AccountId, count: u64) {
        if let Some(row) = self.0.lock().unwrap().row(id) {
            row.mails = count;
        }
    }

    /// Makes `credentials` of this account fail as undecryptable.
    pub fn set_undecryptable(&self, id: AccountId) {
        if let Some(row) = self.0.lock().unwrap().row(id) {
            row.undecryptable = true;
        }
    }

    /// Switches the history of an account on or off, with no audit and no
    /// reset of the state: a switch flipped from a test hook, which cannot
    /// await.
    pub fn set_history_now(&self, id: AccountId, enabled: bool) {
        if let Some(row) = self.0.lock().unwrap().row(id) {
            row.account.history_enabled = enabled;
        }
    }

    /// Marks an account as being removed, with no audit: the removal
    /// begun from a test hook, which cannot await.
    pub fn begin_removal_now(&self, id: AccountId) {
        if let Some(row) = self.0.lock().unwrap().row(id) {
            row.removing = true;
        }
    }

    /// The history state of an account, the default for an unknown id.
    pub fn history(&self, id: AccountId) -> domain::HistoryState {
        self.0
            .lock()
            .unwrap()
            .row(id)
            .map_or_else(domain::HistoryState::default, |r| r.account.history.clone())
    }

    /// The audit entries written, in order, as the repository stored them.
    pub fn audit(&self) -> Vec<AuditEntry> {
        self.0.lock().unwrap().audit.clone()
    }

    /// The `last_sync_at` and `last_error` of an account, `(None, None)`
    /// for an unknown id.
    pub fn synced(&self, id: AccountId) -> (Option<DateTime<Utc>>, Option<String>) {
        self.0.lock().unwrap().row(id).map_or((None, None), |r| {
            (r.account.last_sync_at, r.account.last_error.clone())
        })
    }

    /// The `(limit, deleted)` of each `delete_mails` call, in order.
    pub fn deletions(&self) -> Vec<(u32, u64)> {
        self.0.lock().unwrap().deletions.clone()
    }

    /// How many times `record_sync` was called, whatever it changed.
    pub fn record_sync_calls(&self) -> usize {
        self.0.lock().unwrap().record_syncs
    }
}

#[async_trait]
impl ports::AccountRepository for InMemoryAccounts {
    async fn list(&self) -> Result<Vec<domain::Account>, RepositoryError> {
        let mut s = self.0.lock().unwrap();
        s.take_failure()?;
        Ok(s.rows
            .iter()
            .filter(|r| !r.removing)
            .map(|r| r.account.clone())
            .collect())
    }

    async fn get(&self, id: AccountId) -> Result<Option<domain::Account>, RepositoryError> {
        let mut s = self.0.lock().unwrap();
        s.take_failure()?;
        Ok(s.row(id).filter(|r| !r.removing).map(|r| r.account.clone()))
    }

    async fn find_by_email(
        &self,
        provider: domain::ProviderKind,
        email: &EmailAddress,
    ) -> Result<Option<AccountId>, RepositoryError> {
        let mut s = self.0.lock().unwrap();
        s.take_failure()?;
        Ok(s.rows
            .iter()
            .find(|r| r.account.provider == provider && &r.account.email == email)
            .map(|r| r.account.id))
    }

    async fn removing(&self) -> Result<Vec<(AccountId, domain::ProviderKind)>, RepositoryError> {
        let mut s = self.0.lock().unwrap();
        s.take_failure()?;
        Ok(s.rows
            .iter()
            .filter(|r| r.removing)
            .map(|r| (r.account.id, r.account.provider))
            .collect())
    }

    async fn upsert_connected(
        &self,
        provider: domain::ProviderKind,
        email: &EmailAddress,
        credentials: &ports::ProviderCredentials,
        at: DateTime<Utc>,
        mut audit: AuditEntry,
    ) -> Result<ports::Upserted, RepositoryError> {
        let mut s = self.0.lock().unwrap();
        s.take_failure()?;
        let existing = s
            .rows
            .iter()
            .position(|r| r.account.provider == provider && &r.account.email == email);
        let (id, reconnected) = match existing {
            Some(i) if s.rows[i].removing => return Ok(ports::Upserted::Removing),
            Some(i) => {
                let row = &mut s.rows[i];
                row.account.last_error = None;
                row.account.status = domain::AccountStatus::Connected;
                row.credentials = Some(credentials.expose().to_owned());
                row.undecryptable = false;
                (row.account.id, true)
            }
            None => {
                s.last_id += 1;
                let id = AccountId::new(s.last_id);
                s.rows.push(AccountRow {
                    account: domain::Account {
                        id,
                        provider,
                        email: email.clone(),
                        status: domain::AccountStatus::Connected,
                        last_error: None,
                        history_enabled: false,
                        history: domain::HistoryState::default(),
                        created_at: at,
                        last_sync_at: None,
                    },
                    credentials: Some(credentials.expose().to_owned()),
                    removing: false,
                    mails: 0,
                    undecryptable: false,
                });
                (id, false)
            }
        };
        audit.resource_id = Some(id.get().to_string());
        audit.account_id = Some(id);
        audit.action = if reconnected {
            domain::AuditAction::Reconnected
        } else {
            domain::AuditAction::Added
        };
        s.audit.push(audit);
        Ok(if reconnected {
            ports::Upserted::Reconnected(id)
        } else {
            ports::Upserted::Added(id)
        })
    }

    async fn insert_connected(
        &self,
        provider: domain::ProviderKind,
        email: &EmailAddress,
        credentials: &ports::ProviderCredentials,
        at: DateTime<Utc>,
        audit: AuditEntry,
    ) -> Result<ports::InsertedAccount, RepositoryError> {
        let removing = {
            let mut s = self.0.lock().unwrap();
            s.take_failure()?;
            let mut rows = s.rows.iter();
            rows.find(|r| r.account.provider == provider && &r.account.email == email)
                .map(|r| r.removing)
        };
        match removing {
            Some(true) => Ok(ports::InsertedAccount::Removing),
            Some(false) => Ok(ports::InsertedAccount::Exists),
            None => {
                let added = self.upsert_connected(provider, email, credentials, at, audit);
                let ports::Upserted::Added(id) = added.await? else {
                    unreachable!("no account has that address");
                };
                Ok(ports::InsertedAccount::Added(id))
            }
        }
    }

    async fn credentials(
        &self,
        id: AccountId,
    ) -> Result<Option<ports::ProviderCredentials>, ports::CredentialsError> {
        let mut s = self.0.lock().unwrap();
        s.take_failure()?;
        let Some(row) = s.row(id) else {
            return Ok(None);
        };
        let Some(raw) = row.credentials.clone() else {
            return Ok(None);
        };
        if row.undecryptable {
            return Err(ports::CredentialsError::Undecryptable);
        }
        Ok(Some(ports::ProviderCredentials::new(ports::Secret::new(
            raw,
        ))))
    }

    async fn mark_for_reconnect(
        &self,
        id: AccountId,
        refused: &ports::Refused,
        code: &str,
        audit: AuditEntry,
    ) -> Result<bool, RepositoryError> {
        let mut s = self.0.lock().unwrap();
        s.take_failure()?;
        let Some(row) = s.row(id) else {
            return Ok(false);
        };
        let still_held = match refused {
            ports::Refused::Credentials(refused) => {
                !row.undecryptable && row.credentials.as_deref() == Some(refused.expose())
            }
            ports::Refused::Undecryptable => row.undecryptable && row.credentials.is_some(),
        };
        if row.removing || !still_held {
            return Ok(false);
        }
        row.credentials = None;
        row.account.status = domain::AccountStatus::NeedsReconnect;
        row.account.last_error = Some(code.to_owned());
        s.audit.push(audit);
        Ok(true)
    }

    async fn rotate_credentials(
        &self,
        id: AccountId,
        previous: &ports::ProviderCredentials,
        new: &ports::ProviderCredentials,
    ) -> Result<bool, RepositoryError> {
        let mut s = self.0.lock().unwrap();
        s.take_failure()?;
        let Some(row) = s.row(id) else {
            return Ok(false);
        };
        if row.removing
            || row.undecryptable
            || row.credentials.as_deref() != Some(previous.expose())
        {
            return Ok(false);
        }
        row.credentials = Some(new.expose().to_owned());
        Ok(true)
    }

    async fn record_sync(
        &self,
        id: AccountId,
        at: Option<DateTime<Utc>>,
        last_error: Option<&str>,
    ) -> Result<bool, RepositoryError> {
        let mut s = self.0.lock().unwrap();
        s.take_failure()?;
        s.record_syncs += 1;
        let Some(row) = s.row(id) else {
            return Ok(false);
        };
        if row.removing || row.credentials.is_none() {
            return Ok(false);
        }
        if at.is_some() {
            row.account.last_sync_at = at;
        }
        let changed = row.account.last_error.as_deref() != last_error;
        row.account.last_error = last_error.map(str::to_owned);
        Ok(changed)
    }

    async fn begin_removal(
        &self,
        id: AccountId,
        _at: DateTime<Utc>,
        audit: AuditEntry,
    ) -> Result<bool, RepositoryError> {
        let mut s = self.0.lock().unwrap();
        s.take_failure()?;
        let Some(row) = s.row(id) else {
            return Ok(false);
        };
        if row.removing {
            return Ok(false);
        }
        row.removing = true;
        s.audit.push(audit);
        Ok(true)
    }

    async fn count_mails(&self, id: AccountId) -> Result<u64, RepositoryError> {
        let mut s = self.0.lock().unwrap();
        s.take_failure()?;
        Ok(s.row(id).map_or(0, |r| r.mails))
    }

    async fn delete_mails(&self, id: AccountId, limit: u32) -> Result<u64, RepositoryError> {
        let mut s = self.0.lock().unwrap();
        s.take_failure()?;
        let deleted = match s.row(id) {
            Some(row) => {
                let deleted = row.mails.min(u64::from(limit));
                row.mails -= deleted;
                deleted
            }
            None => 0,
        };
        s.deletions.push((limit, deleted));
        Ok(deleted)
    }

    async fn delete(&self, id: AccountId) -> Result<(), RepositoryError> {
        let mut s = self.0.lock().unwrap();
        s.take_failure()?;
        s.rows.retain(|r| !(r.account.id == id && r.removing));
        Ok(())
    }

    async fn set_history(
        &self,
        id: AccountId,
        enabled: bool,
        mut audit: AuditEntry,
    ) -> Result<Option<bool>, RepositoryError> {
        let mut s = self.0.lock().unwrap();
        s.take_failure()?;
        let Some(row) = s.row(id).filter(|r| !r.removing) else {
            return Ok(None);
        };
        let previous = row.account.history_enabled;
        if enabled {
            row.account.history.done_at = None;
            row.account.history.error = None;
        }
        if previous == enabled {
            return Ok(Some(previous));
        }
        row.account.history_enabled = enabled;
        audit.changes = Some(Changes::diff([(
            "history_enabled",
            AuditValue::from(previous),
            AuditValue::from(enabled),
        )]));
        s.audit.push(audit);
        Ok(Some(previous))
    }

    async fn start_history(
        &self,
        id: AccountId,
        at: DateTime<Utc>,
    ) -> Result<bool, RepositoryError> {
        let mut s = self.0.lock().unwrap();
        s.take_failure()?;
        let Some(row) = s.row(id).filter(|r| !r.removing) else {
            return Ok(false);
        };
        row.account.history.run_at = Some(at);
        row.account.history.error = None;
        Ok(true)
    }

    async fn record_history(
        &self,
        id: AccountId,
        indexed: u64,
        done_at: Option<DateTime<Utc>>,
        error: Option<domain::HistoryErrorCode>,
    ) -> Result<bool, RepositoryError> {
        let mut s = self.0.lock().unwrap();
        s.take_failure()?;
        let Some(row) = s.row(id).filter(|r| !r.removing) else {
            return Ok(false);
        };
        let history = &mut row.account.history;
        history.indexed += indexed;
        if done_at.is_some() {
            history.done_at = done_at;
        }
        history.error = error;
        Ok(true)
    }

    async fn fail_history(
        &self,
        id: AccountId,
        indexed: u64,
        error: domain::HistoryErrorCode,
        at: DateTime<Utc>,
    ) -> Result<bool, RepositoryError> {
        let mut s = self.0.lock().unwrap();
        s.take_failure()?;
        let Some(row) = s.row(id).filter(|r| !r.removing) else {
            return Ok(false);
        };
        let history = &mut row.account.history;
        history.indexed += indexed;
        history.error = Some(error);
        history.run_at = Some(at);
        Ok(true)
    }
}

#[derive(Default)]
struct OAuthState {
    exchange_results: VecDeque<Result<ports::ConnectedAccount, ports::MailProviderError>>,
    revoke_results: VecDeque<Result<(), ports::MailProviderError>>,
    revoke_hangs: bool,
    exchanges: Vec<(String, String)>,
    revoked: Vec<String>,
}

/// An [`ports::OAuthConnector`] that answers from a script. Test-only:
/// it records the verifier and the credentials it receives as plain
/// strings.
#[derive(Default)]
pub struct FakeOAuthConnector(Mutex<OAuthState>);

impl FakeOAuthConnector {
    pub fn new() -> std::sync::Arc<FakeOAuthConnector> {
        std::sync::Arc::new(FakeOAuthConnector::default())
    }

    /// Queues the answer of the next unanswered `exchange`; without one
    /// `exchange` fails with `Failed`.
    pub fn push_exchange(&self, result: Result<ports::ConnectedAccount, ports::MailProviderError>) {
        self.0.lock().unwrap().exchange_results.push_back(result);
    }

    /// Queues the answer of the next `revoke`; without one it succeeds.
    pub fn push_revoke(&self, result: Result<(), ports::MailProviderError>) {
        self.0.lock().unwrap().revoke_results.push_back(result);
    }

    /// Makes the next `revoke` never resolve.
    pub fn revoke_hangs(&self) {
        self.0.lock().unwrap().revoke_hangs = true;
    }

    /// The `(code, code_verifier)` of each `exchange`.
    pub fn exchanges(&self) -> Vec<(String, String)> {
        self.0.lock().unwrap().exchanges.clone()
    }

    /// The credentials of each `revoke`.
    pub fn revoked(&self) -> Vec<String> {
        self.0.lock().unwrap().revoked.clone()
    }
}

#[async_trait]
impl ports::OAuthConnector for FakeOAuthConnector {
    fn authorize_url(&self, state: &str, code_challenge: &str) -> String {
        format!("https://auth.example.com/?state={state}&code_challenge={code_challenge}")
    }

    async fn exchange(
        &self,
        code: &str,
        code_verifier: &str,
    ) -> Result<ports::ConnectedAccount, ports::MailProviderError> {
        let mut s = self.0.lock().unwrap();
        s.exchanges
            .push((code.to_owned(), code_verifier.to_owned()));
        s.exchange_results.pop_front().unwrap_or_else(|| {
            Err(ports::MailProviderError::Failed {
                detail: "unscripted_exchange".to_owned(),
            })
        })
    }

    async fn revoke(
        &self,
        credentials: &ports::ProviderCredentials,
    ) -> Result<(), ports::MailProviderError> {
        let hangs = {
            let mut s = self.0.lock().unwrap();
            s.revoked.push(credentials.expose().to_owned());
            std::mem::take(&mut s.revoke_hangs)
        };
        if hangs {
            futures_util::future::pending::<()>().await;
        }
        self.0
            .lock()
            .unwrap()
            .revoke_results
            .pop_front()
            .unwrap_or(Ok(()))
    }
}

type ConnectHook = Box<dyn FnOnce() + Send>;

/// A [`ports::PasswordConnector`] that answers from a script. Test-only: it
/// records the passwords it receives as plain strings.
#[derive(Default)]
pub struct FakePasswordConnector {
    results: Mutex<VecDeque<Result<ports::ProviderCredentials, ports::ConnectFailure>>>,
    logins: Mutex<Vec<ports::PasswordLogin>>,
    hook: Mutex<Option<ConnectHook>>,
}

impl FakePasswordConnector {
    pub fn new() -> std::sync::Arc<FakePasswordConnector> {
        std::sync::Arc::default()
    }

    /// Queues the answer of the next unanswered `connect`; without one the
    /// login is refused.
    pub fn push(&self, result: Result<ports::ProviderCredentials, ports::ConnectFailure>) {
        self.results.lock().unwrap().push_back(result);
    }

    /// Runs `hook` during the next `connect`, to change the world meanwhile.
    pub fn during(&self, hook: impl FnOnce() + Send + 'static) {
        *self.hook.lock().unwrap() = Some(Box::new(hook));
    }

    /// The login of each `connect`.
    pub fn logins(&self) -> Vec<ports::PasswordLogin> {
        self.logins.lock().unwrap().clone()
    }
}

#[async_trait]
impl ports::PasswordConnector for FakePasswordConnector {
    async fn connect(
        &self,
        login: &ports::PasswordLogin,
    ) -> Result<ports::ProviderCredentials, ports::ConnectFailure> {
        self.logins.lock().unwrap().push(login.clone());
        if let Some(hook) = self.hook.lock().unwrap().take() {
            hook();
        }
        let next = self.results.lock().unwrap().pop_front();
        next.unwrap_or(Err(ports::ConnectFailure::LoginRefused))
    }
}

/// What a [`FakeSleeper`] does when asked to sleep.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SleepMode {
    /// Never resolves: a timeout racing it never fires.
    Never,
    /// Resolves at once: a timeout racing it fires first.
    Instant,
}

/// A [`ports::Sleeper`] that does not wait.
#[derive(Debug)]
pub struct FakeSleeper(SleepMode);

impl FakeSleeper {
    pub fn new(mode: SleepMode) -> std::sync::Arc<FakeSleeper> {
        std::sync::Arc::new(FakeSleeper(mode))
    }
}

#[async_trait]
impl ports::Sleeper for FakeSleeper {
    async fn sleep(&self, _duration: std::time::Duration) {
        if self.0 == SleepMode::Never {
            futures_util::future::pending::<()>().await;
        }
    }
}

type SleepHook = Box<dyn Fn() + Send + Sync>;

/// A [`ports::Sleeper`] that resolves at once and records every duration
/// it was asked for; [`on_sleep`](Self::on_sleep) runs a hook on each
/// call, to change the world during a wait.
#[derive(Default)]
pub struct RecordingSleeper {
    slept: Mutex<Vec<std::time::Duration>>,
    hook: Mutex<Option<SleepHook>>,
}

impl RecordingSleeper {
    pub fn new() -> std::sync::Arc<RecordingSleeper> {
        std::sync::Arc::new(RecordingSleeper::default())
    }

    /// Runs `hook` at every later sleep.
    pub fn on_sleep(&self, hook: impl Fn() + Send + Sync + 'static) {
        *self.hook.lock().unwrap() = Some(Box::new(hook));
    }

    /// The durations asked for, in order.
    pub fn slept(&self) -> Vec<std::time::Duration> {
        self.slept.lock().unwrap().clone()
    }

    /// The sum of the durations asked for.
    pub fn total(&self) -> std::time::Duration {
        self.slept().iter().sum()
    }
}

#[async_trait]
impl ports::Sleeper for RecordingSleeper {
    async fn sleep(&self, duration: std::time::Duration) {
        self.slept.lock().unwrap().push(duration);
        if let Some(hook) = self.hook.lock().unwrap().as_ref() {
            hook();
        }
    }
}

#[cfg(test)]
mod account_fakes_tests {
    use chrono::TimeZone;
    use domain::{Actor, AuditAction, ProviderKind, Resource, SystemTask};
    use ports::{AccountRepository, ProviderCredentials, Secret, Upserted};

    use super::*;

    fn at() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 8, 9, 0, 0).unwrap()
    }

    fn entry(action: AuditAction) -> AuditEntry {
        AuditEntry::new(
            at(),
            &Actor::system(SystemTask::Sync),
            Resource::Account,
            action,
        )
    }

    async fn connect(repo: &InMemoryAccounts, address: &str) -> Upserted {
        repo.upsert_connected(
            ProviderKind::Gmail,
            &EmailAddress::parse(address).unwrap(),
            &ProviderCredentials::new(Secret::new("secret".into())),
            at(),
            entry(AuditAction::Added),
        )
        .await
        .unwrap()
    }

    #[tokio::test]
    async fn in_memory_accounts_never_reuse_an_id_after_a_removal() {
        let repo = InMemoryAccounts::new();
        let Upserted::Added(first) = connect(&repo, "alice@example.com").await else {
            panic!("expected an insert");
        };
        assert!(
            repo.begin_removal(first, at(), entry(AuditAction::Removed))
                .await
                .unwrap()
        );
        repo.delete(first).await.unwrap();
        let Upserted::Added(second) = connect(&repo, "bob@example.com").await else {
            panic!("expected an insert");
        };
        assert_ne!(first, second);
        assert!(repo.get(first).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn in_memory_accounts_audit_a_reconnection_and_skip_a_removing_account() {
        let repo = InMemoryAccounts::new();
        let Upserted::Added(id) = connect(&repo, "alice@example.com").await else {
            panic!("expected an insert");
        };
        assert_eq!(
            connect(&repo, "alice@example.com").await,
            Upserted::Reconnected(id)
        );
        let audit = repo.audit();
        assert_eq!(audit[1].action, AuditAction::Reconnected);
        assert_eq!(audit[1].resource_id.as_deref(), Some("1"));
        assert_eq!(audit[1].account_id, Some(id));
        repo.begin_removal(id, at(), entry(AuditAction::Removed))
            .await
            .unwrap();
        let before = repo.audit().len();
        assert_eq!(
            connect(&repo, "alice@example.com").await,
            Upserted::Removing
        );
        assert_eq!(repo.audit().len(), before);
    }

    #[tokio::test]
    async fn fake_sleeper_instant_resolves_and_never_does_not() {
        use ports::Sleeper;
        let d = std::time::Duration::from_secs(10);
        FakeSleeper::new(SleepMode::Instant).sleep(d).await;
        let never = FakeSleeper::new(SleepMode::Never);
        let raced = futures_util::future::select(
            Box::pin(never.sleep(d)),
            Box::pin(futures_util::future::ready(())),
        )
        .await;
        assert!(matches!(raced, futures_util::future::Either::Right(_)));
    }
}

/// A [`ports::SyncStateRepository`] in memory: the default state until
/// written, one entry per account and folder. Then the mails waiting.
#[derive(Debug, Default)]
pub struct InMemorySyncState(
    Mutex<HashMap<(AccountId, domain::SyncFolder), ports::SyncState>>,
    Mutex<HashMap<(AccountId, ProviderMailId), DateTime<Utc>>>,
);

impl InMemorySyncState {
    pub fn new() -> std::sync::Arc<InMemorySyncState> {
        std::sync::Arc::new(InMemorySyncState::default())
    }

    /// The stored state, the default one when nothing was written.
    pub fn state(&self, account: AccountId, folder: domain::SyncFolder) -> ports::SyncState {
        self.0
            .lock()
            .unwrap()
            .get(&(account, folder))
            .copied()
            .unwrap_or_default()
    }
}

#[async_trait]
impl ports::SyncStateRepository for InMemorySyncState {
    async fn get(
        &self,
        account: AccountId,
        folder: domain::SyncFolder,
    ) -> Result<ports::SyncState, RepositoryError> {
        Ok(self.state(account, folder))
    }

    async fn set_days(
        &self,
        account: AccountId,
        folder: domain::SyncFolder,
        days: u32,
    ) -> Result<(), RepositoryError> {
        self.0
            .lock()
            .unwrap()
            .entry((account, folder))
            .or_default()
            .days = days;
        Ok(())
    }

    async fn set_retry_from(
        &self,
        account: AccountId,
        folder: domain::SyncFolder,
        retry_from: Option<DateTime<Utc>>,
    ) -> Result<(), RepositoryError> {
        self.0
            .lock()
            .unwrap()
            .entry((account, folder))
            .or_default()
            .retry_from = retry_from;
        Ok(())
    }

    async fn record_waiting(
        &self,
        account: AccountId,
        pass: &ports::InboxPass,
    ) -> Result<bool, RepositoryError> {
        let mut waiting = self.1.lock().unwrap();
        let before = waiting.len();
        waiting.retain(|(owner, id), listed_since| {
            *owner != account
                || pass.left.contains(id)
                || !(pass.settled.contains(id)
                    || pass.complete && (pass.whole || *listed_since >= pass.since))
        });
        for id in &pass.left {
            let since = waiting.entry((account, id.clone())).or_insert(pass.since);
            *since = pass.since.max(*since);
        }
        Ok(waiting.len() != before)
    }

    async fn waiting(&self) -> Result<u64, RepositoryError> {
        Ok(self.1.lock().unwrap().len() as u64)
    }
}

/// A [`ports::ResyncRepository`] in memory, with the SQLite adapter's
/// rules: the default state until written. The prune's `total` comes from
/// the shared [`PrunedTotals`] (see [`InMemoryMails::with_resync`]).
#[derive(Debug, Default)]
pub struct InMemoryResync {
    states: Mutex<HashMap<AccountId, domain::ResyncState>>,
    pruned_totals: PrunedTotals,
    /// The entries `accept_prune` wrote, oldest first.
    audit: Mutex<Vec<AuditEntry>>,
    fail_next: Mutex<Option<RepositoryError>>,
    fail_next_request: Mutex<Option<RepositoryError>>,
    fail_next_start: Mutex<Option<RepositoryError>>,
    fail_next_clear_label_stalls: Mutex<Option<RepositoryError>>,
    fail_next_checkpoint: Mutex<Option<RepositoryError>>,
    checkpoints: Mutex<Vec<domain::LabelCheckpoint>>,
}

impl InMemoryResync {
    pub fn new() -> std::sync::Arc<InMemoryResync> {
        std::sync::Arc::new(InMemoryResync::default())
    }

    /// The stored state, the default one when nothing was written, with
    /// the account's pruned total in its prune state.
    pub fn state(&self, account: AccountId) -> domain::ResyncState {
        let mut state = self
            .states
            .lock()
            .unwrap()
            .get(&account)
            .cloned()
            .unwrap_or_default();
        if let Some(prune) = &mut state.prune {
            prune.total = self.pruned_total(account);
        }
        state
    }

    /// The rows pruned for the account, as `pruned_total` stores them.
    pub fn pruned_total(&self, account: AccountId) -> u64 {
        let total = self.pruned_totals.lock().unwrap().get(&account).copied();
        total.unwrap_or(0)
    }

    /// The audit entries `accept_prune` and `done` wrote, oldest first.
    pub fn audit(&self) -> Vec<AuditEntry> {
        self.audit.lock().unwrap().clone()
    }

    /// Makes the next `get` fail with `error`, once.
    pub fn fail_next(&self, error: RepositoryError) {
        *self.fail_next.lock().unwrap() = Some(error);
    }

    /// Makes the next `request` fail with `error`, once.
    pub fn fail_next_request(&self, error: RepositoryError) {
        *self.fail_next_request.lock().unwrap() = Some(error);
    }

    /// Makes the next `start` fail with `error`, once.
    pub fn fail_next_start(&self, error: RepositoryError) {
        *self.fail_next_start.lock().unwrap() = Some(error);
    }

    /// Makes the next `clear_label_stalls` fail with `error`, once.
    pub fn fail_next_clear_label_stalls(&self, error: RepositoryError) {
        *self.fail_next_clear_label_stalls.lock().unwrap() = Some(error);
    }

    /// Makes the next `label_checkpoint` fail with `error`, once.
    pub fn fail_next_checkpoint(&self, error: RepositoryError) {
        *self.fail_next_checkpoint.lock().unwrap() = Some(error);
    }

    /// The `label_checkpoint` writes made so far (a failed one does not
    /// count).
    pub fn checkpoints(&self) -> usize {
        self.checkpoints.lock().unwrap().len()
    }

    /// The `label_checkpoint` writes made so far, oldest first.
    pub fn written_checkpoints(&self) -> Vec<domain::LabelCheckpoint> {
        self.checkpoints.lock().unwrap().clone()
    }

    /// Replaces the stored state, as the inventory step would set
    /// `inventoried_at`. A prune state also sets the pruned total.
    pub fn set(&self, account: AccountId, state: domain::ResyncState) {
        if let Some(prune) = &state.prune {
            self.pruned_totals
                .lock()
                .unwrap()
                .insert(account, prune.total);
        }
        self.states.lock().unwrap().insert(account, state);
    }
}

#[async_trait]
impl ports::ResyncRepository for InMemoryResync {
    async fn get(&self, account: AccountId) -> Result<domain::ResyncState, RepositoryError> {
        if let Some(error) = self.fail_next.lock().unwrap().take() {
            return Err(error);
        }
        Ok(self.state(account))
    }

    async fn request(
        &self,
        account: AccountId,
        at: DateTime<Utc>,
        classify: bool,
        sync_labels: bool,
    ) -> Result<(), RepositoryError> {
        if let Some(error) = self.fail_next_request.lock().unwrap().take() {
            return Err(error);
        }
        let mut map = self.states.lock().unwrap();
        let state = map.entry(account).or_default();
        state.requested_at = Some(at);
        state.classify |= classify;
        state.sync_labels |= sync_labels;
        Ok(())
    }

    async fn start(&self, account: AccountId, at: DateTime<Utc>) -> Result<bool, RepositoryError> {
        if let Some(error) = self.fail_next_start.lock().unwrap().take() {
            return Err(error);
        }
        let mut map = self.states.lock().unwrap();
        let state = map.entry(account).or_default();
        if state.started_at.is_none() {
            state.started_at = Some(at);
            state.run_sync_labels = state.sync_labels;
            state.sync_labels = false;
            state.label_after = None;
            state.label_walked = None;
            state.label_failed.clear();
            state.label_blocked = None;
            state.label_stalled_since = None;
            state.label_abandoned = None;
        }
        Ok(state.run_sync_labels)
    }

    async fn inventoried(
        &self,
        account: AccountId,
        at: DateTime<Utc>,
    ) -> Result<(), RepositoryError> {
        let mut map = self.states.lock().unwrap();
        if let Some(state) = map.get_mut(&account)
            && state.started_at.is_some()
        {
            state.inventoried_at = Some(at);
        }
        Ok(())
    }

    async fn label_checkpoint(
        &self,
        account: AccountId,
        checkpoint: &domain::LabelCheckpoint,
    ) -> Result<(), RepositoryError> {
        if let Some(error) = self.fail_next_checkpoint.lock().unwrap().take() {
            return Err(error);
        }
        self.checkpoints.lock().unwrap().push(checkpoint.clone());
        let mut map = self.states.lock().unwrap();
        if let Some(state) = map.get_mut(&account)
            && state.started_at.is_some()
        {
            if let Some(after) = checkpoint.after {
                state.label_after = Some(after);
            }
            if let Some(walked) = checkpoint.walked {
                state.label_walked = walked;
            }
            if let Some(failed) = &checkpoint.failed {
                state.label_failed = failed.clone();
            }
            if checkpoint.blocked.is_some() {
                state.label_blocked = checkpoint.blocked;
            }
            if let Some(since) = checkpoint.stalled_since {
                state.label_stalled_since = since;
            }
            if state.label_abandoned.is_none() {
                state.label_abandoned = checkpoint.abandon.clone();
            }
        }
        Ok(())
    }

    async fn clear_label_stalls(&self) -> Result<(), RepositoryError> {
        if let Some(error) = self.fail_next_clear_label_stalls.lock().unwrap().take() {
            return Err(error);
        }
        for state in self.states.lock().unwrap().values_mut() {
            state.label_stalled_since = None;
        }
        Ok(())
    }

    async fn done(
        &self,
        account: AccountId,
        started_at: DateTime<Utc>,
        audit: Option<AuditEntry>,
    ) -> Result<(), RepositoryError> {
        let mut map = self.states.lock().unwrap();
        let Some(state) = map.get_mut(&account) else {
            return Ok(());
        };
        state.last_done_at = Some(started_at);
        state.started_at = None;
        state.inventoried_at = None;
        state.run_sync_labels = false;
        state.label_after = None;
        state.label_walked = None;
        state.label_failed.clear();
        state.label_blocked = None;
        state.label_stalled_since = None;
        state.label_abandoned = None;
        if let Some(entry) = audit {
            self.audit.lock().unwrap().push(entry);
        }
        if state.requested_at.is_some_and(|at| at <= started_at) {
            state.requested_at = None;
            state.classify = false;
        }
        Ok(())
    }

    async fn pruned(
        &self,
        account: AccountId,
        prune: &domain::PruneState,
        clear_accepted: bool,
    ) -> Result<(), RepositoryError> {
        let mut map = self.states.lock().unwrap();
        let state = map.entry(account).or_default();
        let accepted = match &state.prune {
            Some(old) if !clear_accepted => old.accepted,
            _ => None,
        };
        // The total is read from the shared count, never written here.
        state.prune = Some(domain::PruneState {
            accepted,
            total: 0,
            ..prune.clone()
        });
        Ok(())
    }

    async fn accept_prune(
        &self,
        account: AccountId,
        expected_missing: u64,
        audit: AuditEntry,
    ) -> Result<bool, RepositoryError> {
        let mut map = self.states.lock().unwrap();
        let Some(prune) = map.get_mut(&account).and_then(|s| s.prune.as_mut()) else {
            return Ok(false);
        };
        if prune.status != domain::PruneStatus::Suspended || prune.missing != expected_missing {
            return Ok(false);
        }
        prune.accepted = Some(expected_missing);
        self.audit.lock().unwrap().push(audit);
        Ok(true)
    }
}

/// The sync settings of the tests: the defaults of the configuration
/// (poll 60 s, backfill 3 days, junk 30, index 90, 200 mails per cycle).
pub fn sync_policy() -> domain::SyncPolicy {
    domain::SyncPolicy {
        poll_interval: std::time::Duration::from_secs(60),
        backfill_days: 3,
        junk_days: 30,
        index_days: 90,
        index_per_cycle: 200,
        resync_interval: Some(std::time::Duration::from_secs(24 * 3600)),
        label_stall: std::time::Duration::from_secs(6 * 3600),
        label_retry: std::time::Duration::from_secs(30 * 86_400),
    }
}

/// A [`ports::StopSignal`] the test raises with [`stop`](Self::stop).
#[derive(Debug, Default)]
pub struct StopFlag(std::sync::atomic::AtomicBool);

impl StopFlag {
    pub fn new() -> StopFlag {
        StopFlag::default()
    }

    pub fn stop(&self) {
        self.0.store(true, std::sync::atomic::Ordering::SeqCst);
    }
}

impl ports::StopSignal for StopFlag {
    fn stopped(&self) -> bool {
        self.0.load(std::sync::atomic::Ordering::SeqCst)
    }
}

#[cfg(test)]
mod label_fakes_tests {
    use chrono::TimeZone;
    use domain::{ActionStatus, AiOutcome, Category, Location, MailMeta, ResyncState, TagKey};
    use ports::{
        Billing, Inserted, LabelRow, MailRepository, NewMail, ResyncRepository,
        StoredClassification, StoredUsage,
    };

    use super::*;

    fn t0() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 8, 9, 0, 0).unwrap()
    }

    fn new_mail(id: &str, location: Location) -> NewMail {
        NewMail {
            meta: MailMeta {
                account: AccountId::new(1),
                provider_id: ProviderMailId::new(id).unwrap(),
                thread: None,
                received_at: t0(),
                sender: Some(EmailAddress::parse("alice@example.test").unwrap()),
                sender_name: None,
                recipients: vec![],
                subject: "Invented subject".to_owned(),
                dmarc_passed: true,
                is_read: None,
                locked: false,
                location: location.clone(),
            },
            message_key: None,
            body: String::new(),
            source: location,
            category: None,
            classification: None,
            classified_at: None,
            usage: Some(StoredUsage {
                model: None,
                input_tokens: 7,
                output_tokens: 3,
                billing: Billing::Api,
            }),
            ai_outcome: AiOutcome::NotAsked,
            ai_tried_at: None,
            action: None,
            action_status: None::<ActionStatus>,
            action_origin: domain::ActionOrigin::ClaudeDecision,
        }
    }

    async fn store(repo: &InMemoryMails, id: &str, location: Location) -> MailId {
        match repo.insert(new_mail(id, location), None).await.unwrap() {
            Inserted::Stored(id) => id,
            other => panic!("{other:?}"),
        }
    }

    fn tag(key: &str) -> TagKey {
        TagKey::from_stored(key).unwrap()
    }

    #[tokio::test]
    async fn label_rows_skips_trash_gone_other_accounts_and_old_rows() {
        let repo = InMemoryMails::new();
        let inbox = store(&repo, "m1", Location::Inbox).await;
        let _trash = store(&repo, "m2", Location::Trash).await;
        let archive = store(&repo, "m3", Location::Archive).await;
        let gone = store(&repo, "m4", Location::Inbox).await;
        repo.0
            .lock()
            .unwrap()
            .current
            .get_mut(&gone)
            .unwrap()
            .gone_since = Some(t0());
        let account = AccountId::new(1);
        let rows = repo
            .label_rows(account, Some(t0()), None, MailId::new(i64::MAX), 10)
            .await
            .unwrap();
        assert_eq!(
            rows.iter().map(|r: &LabelRow| r.id).collect::<Vec<_>>(),
            [inbox, archive]
        );
        let page = repo
            .label_rows(account, Some(t0()), Some(inbox), MailId::new(i64::MAX), 1)
            .await
            .unwrap();
        assert_eq!(page.iter().map(|r| r.id).collect::<Vec<_>>(), [archive]);
        let later = t0() + chrono::TimeDelta::seconds(1);
        assert!(
            repo.label_rows(account, Some(later), None, MailId::new(i64::MAX), 10)
                .await
                .unwrap()
                .is_empty()
        );
        assert!(
            repo.label_rows(
                AccountId::new(2),
                Some(t0()),
                None,
                MailId::new(i64::MAX),
                10
            )
            .await
            .unwrap()
            .is_empty()
        );
    }

    /// A sent mail is never classified, so the label check skips it (#30).
    #[tokio::test]
    async fn label_rows_skip_sent_mails() {
        let repo = InMemoryMails::new();
        let inbox = store(&repo, "m1", Location::Inbox).await;
        let _sent = store(&repo, "m2", Location::Sent).await;
        let rows = repo
            .label_rows(AccountId::new(1), None, None, MailId::new(i64::MAX), 10)
            .await
            .unwrap();
        assert_eq!(rows.iter().map(|r| r.id).collect::<Vec<_>>(), [inbox]);
    }

    #[tokio::test]
    async fn label_rows_without_since_has_no_date_bound() {
        let repo = InMemoryMails::new();
        let inbox = store(&repo, "m1", Location::Inbox).await;
        let later = t0() + chrono::TimeDelta::seconds(1);
        let rows = repo
            .label_rows(AccountId::new(1), None, None, MailId::new(i64::MAX), 10)
            .await
            .unwrap();
        assert_eq!(rows.iter().map(|r| r.id).collect::<Vec<_>>(), [inbox]);
        assert_eq!(rows[0].received_at, t0());
        assert!(
            repo.label_rows(
                AccountId::new(1),
                Some(later),
                None,
                MailId::new(i64::MAX),
                10
            )
            .await
            .unwrap()
            .is_empty()
        );
    }

    #[tokio::test]
    async fn label_rows_stops_at_up_to() {
        let repo = InMemoryMails::new();
        let first = store(&repo, "m1", Location::Inbox).await;
        let second = store(&repo, "m2", Location::Inbox).await;
        let _third = store(&repo, "m3", Location::Inbox).await;
        let rows = repo
            .label_rows(AccountId::new(1), Some(t0()), None, second, 10)
            .await
            .unwrap();
        assert_eq!(
            rows.iter().map(|r| r.id).collect::<Vec<_>>(),
            [first, second]
        );
    }

    #[tokio::test]
    async fn last_id_and_label_target_read_the_current_rows() {
        let repo = InMemoryMails::new();
        assert_eq!(repo.last_id(AccountId::new(1)).await.unwrap(), None);
        let first = store(&repo, "m1", Location::Inbox).await;
        let second = store(&repo, "m2", Location::Archive).await;
        assert_eq!(repo.last_id(AccountId::new(1)).await.unwrap(), Some(second));
        assert_eq!(repo.last_id(AccountId::new(2)).await.unwrap(), None);

        repo.0
            .lock()
            .unwrap()
            .current
            .get_mut(&first)
            .unwrap()
            .gone_since = Some(t0());
        let target = repo.label_target(first).await.unwrap().unwrap();
        assert!(target.gone && !target.pending);
        assert_eq!(target.location, Location::Inbox);
        let target = repo.label_target(second).await.unwrap().unwrap();
        assert!(!target.gone && !target.pending);
        assert_eq!(target.location, Location::Archive);
        assert_eq!(target.category, None);
        assert_eq!(target.touched_at, None);

        // Categorised, then moved by `ProcessMail`: `record_action` sets
        // the new id and `touched_at`.
        repo.edit(second, |mail, _| mail.category = Some(Category::Unknown));
        let at = t0() + TimeDelta::hours(1);
        repo.record_action(
            second,
            ports::ActionResult {
                status: ActionStatus::Applied,
                location: Location::Trash,
                provider_id: ProviderMailId::new("m2-moved").unwrap(),
                review: None,
                at,
            },
            None,
        )
        .await
        .unwrap();
        let target = repo.label_target(second).await.unwrap().unwrap();
        assert_eq!(target.category, Some(Category::Unknown));
        assert_eq!(target.touched_at, Some(at));
        assert_eq!(target.location, Location::Trash);
        assert_eq!(target.provider_id.as_str(), "m2-moved");

        let pending = NewMail {
            action: Some(domain::PlannedAction::Junk),
            action_status: Some(ActionStatus::Pending),
            action_origin: domain::ActionOrigin::ClaudeDecision,
            ..new_mail("m3", Location::Inbox)
        };
        let Inserted::Stored(pending) = repo.insert(pending, None).await.unwrap() else {
            panic!("not stored");
        };
        assert!(repo.label_target(pending).await.unwrap().unwrap().pending);
        assert_eq!(repo.label_target(MailId::new(999)).await.unwrap(), None);
    }

    #[tokio::test]
    async fn adopt_category_is_a_compare_and_set() {
        let repo = InMemoryMails::new();
        let id = store(&repo, "m1", Location::Inbox).await;
        assert!(
            !repo
                .adopt_category(id, Some(Category::Unknown), tag("work"), None)
                .await
                .unwrap()
        );
        assert!(
            repo.adopt_category(id, None, tag("work"), None)
                .await
                .unwrap()
        );
        let row = &repo.rows()[0].1;
        assert_eq!(row.category, Some(Category::Tag(tag("work"))));
        assert_eq!(row.ai_outcome, AiOutcome::Adopted);
        assert!(
            !repo
                .adopt_category(id, Some(Category::Unknown), tag("news"), None)
                .await
                .unwrap()
        );
        assert!(
            !repo
                .adopt_category(MailId::new(99), None, tag("work"), None)
                .await
                .unwrap()
        );
    }

    #[tokio::test]
    async fn store_classification_only_when_unclassified() {
        let repo = InMemoryMails::new();
        let id = store(&repo, "m1", Location::Inbox).await;
        let answer = StoredClassification {
            category: Category::Unknown,
            classification: None,
            classified_at: t0(),
            usage: Some(StoredUsage {
                model: Some("invented-model".into()),
                input_tokens: 100,
                output_tokens: 20,
                billing: Billing::Api,
            }),
            ai_outcome: AiOutcome::Refused,
        };
        assert!(
            repo.store_classification(id, answer.clone(), None)
                .await
                .unwrap()
        );
        let row = repo.rows()[0].1.clone();
        assert_eq!(row.category, Some(Category::Unknown));
        assert_eq!(row.classified_at, Some(t0()));
        assert_eq!(row.ai_outcome, AiOutcome::Refused);
        let usage = row.usage.unwrap();
        assert_eq!((usage.input_tokens, usage.output_tokens), (107, 23));
        assert!(!repo.store_classification(id, answer, None).await.unwrap());
        assert_eq!(repo.rows()[0].1.usage.as_ref().unwrap().input_tokens, 107);
    }

    #[tokio::test]
    async fn a_new_answer_or_an_adopted_tag_ends_a_correction() {
        use ports::CorrectionRepository;
        for adopted in [false, true] {
            let repo = InMemoryMails::new();
            let id = store(&repo, "m1", Location::Inbox).await;
            let entry = || {
                let actor = domain::Actor::system(domain::SystemTask::Cli);
                let action = domain::AuditAction::Corrected;
                AuditEntry::new(t0(), &actor, domain::Resource::Mail, action)
            };
            let work = tag("work");
            repo.correct_tag(id, Some(&work), None, t0(), entry())
                .await
                .unwrap();
            repo.flag_phishing(id, true, entry()).await.unwrap();
            assert!(repo.sorting(id).correction.is_some());
            // Its tag is deleted.
            repo.edit(id, |mail, _| mail.category = None);
            if adopted {
                let written = repo.adopt_category(id, None, tag("work"), None).await;
                assert!(written.unwrap());
            } else {
                let answer = StoredClassification {
                    category: Category::Unknown,
                    classification: None,
                    classified_at: t0(),
                    usage: None,
                    ai_outcome: AiOutcome::Refused,
                };
                assert!(repo.store_classification(id, answer, None).await.unwrap());
            }
            assert_eq!(repo.sorting(id).correction, None);
            // Neither clears a flag the user may have set.
            assert!(repo.sorting(id).is_phishing);
        }
    }

    fn rejection_usage() -> Option<StoredUsage> {
        Some(StoredUsage {
            model: Some("invented-model".into()),
            input_tokens: 10,
            output_tokens: 5,
            billing: Billing::Subscription,
        })
    }

    #[tokio::test]
    async fn remember_rejection_marks_an_uncategorised_mail() {
        let repo = InMemoryMails::new();
        let id = store(&repo, "m1", Location::Inbox).await;
        let at = t0() + TimeDelta::hours(2);
        assert!(
            repo.remember_rejection(id, AiOutcome::Rejected, at, rejection_usage())
                .await
                .unwrap()
        );
        assert_eq!(repo.ai_memory(id), Some((AiOutcome::Rejected, Some(at))));
        let row = repo.rows()[0].1.clone();
        assert_eq!(row.category, None);
        assert_eq!(row.classified_at, None);
        // Tokens added; model and billing left alone.
        assert_eq!(
            row.usage,
            Some(StoredUsage {
                model: None,
                input_tokens: 17,
                output_tokens: 8,
                billing: Billing::Api,
            })
        );
        assert!(repo.audit().is_empty());
        // A row without usage gains the tokens, never the model.
        let bare = NewMail {
            usage: None,
            ..new_mail("m2", Location::Inbox)
        };
        let Inserted::Stored(bare) = repo.insert(bare, None).await.unwrap() else {
            panic!("not stored");
        };
        assert!(
            repo.remember_rejection(bare, AiOutcome::Failed, at, rejection_usage())
                .await
                .unwrap()
        );
        let usage = repo.rows()[1].1.usage.clone().unwrap();
        assert_eq!(
            (usage.model, usage.input_tokens, usage.output_tokens),
            (None, 10, 5)
        );
        assert_eq!(repo.ai_memory(bare), Some((AiOutcome::Failed, Some(at))));
    }

    #[tokio::test]
    async fn remember_rejection_leaves_a_categorised_mail() {
        let repo = InMemoryMails::new();
        let classified = NewMail {
            category: Some(Category::Unknown),
            ai_outcome: AiOutcome::Refused,
            ..new_mail("m1", Location::Inbox)
        };
        let Inserted::Stored(id) = repo.insert(classified, None).await.unwrap() else {
            panic!("not stored");
        };
        assert!(
            !repo
                .remember_rejection(id, AiOutcome::Rejected, t0(), rejection_usage())
                .await
                .unwrap()
        );
        assert_eq!(repo.ai_memory(id), Some((AiOutcome::Refused, None)));
        assert_eq!(repo.rows()[0].1.usage.as_ref().unwrap().input_tokens, 7);
    }

    #[tokio::test]
    async fn remember_rejection_unknown_id() {
        let repo = InMemoryMails::new();
        assert!(
            !repo
                .remember_rejection(MailId::new(99), AiOutcome::Failed, t0(), None)
                .await
                .unwrap()
        );
        assert_eq!(repo.ai_memory(MailId::new(99)), None);
    }

    #[tokio::test]
    async fn fail_next_remember_fails_only_remember_rejection() {
        let repo = InMemoryMails::new();
        let id = store(&repo, "m1", Location::Inbox).await;
        repo.fail_next_remember(RepositoryError("boom".into()));
        assert!(repo.label_target(id).await.unwrap().is_some());
        assert!(
            repo.remember_rejection(id, AiOutcome::Rejected, t0(), None)
                .await
                .is_err()
        );
        assert_eq!(repo.ai_memory(id), Some((AiOutcome::NotAsked, None)));
        // Once only.
        assert!(
            repo.remember_rejection(id, AiOutcome::Rejected, t0(), None)
                .await
                .unwrap()
        );
    }

    #[tokio::test]
    async fn label_rows_carries_the_seeded_memory() {
        let repo = InMemoryMails::new();
        let seeded = store(&repo, "m1", Location::Inbox).await;
        let fresh = store(&repo, "m2", Location::Inbox).await;
        let at = t0() + TimeDelta::hours(1);
        repo.set_ai_memory(seeded, AiOutcome::Failed, Some(at));
        let rows = repo
            .label_rows(
                AccountId::new(1),
                Some(t0()),
                None,
                MailId::new(i64::MAX),
                10,
            )
            .await
            .unwrap();
        let seen: Vec<_> = rows
            .iter()
            .map(|r| (r.id, r.ai_outcome, r.ai_tried_at))
            .collect();
        assert_eq!(
            seen,
            [
                (seeded, Some(AiOutcome::Failed), Some(at)),
                (fresh, Some(AiOutcome::NotAsked), None),
            ]
        );
    }

    #[tokio::test]
    async fn inventoried_needs_a_run() {
        let repo = InMemoryResync::new();
        let a = AccountId::new(1);
        repo.inventoried(a, t0()).await.unwrap();
        assert_eq!(repo.state(a), ResyncState::default());
        repo.start(a, t0()).await.unwrap();
        repo.inventoried(a, t0()).await.unwrap();
        assert_eq!(repo.state(a).inventoried_at, Some(t0()));
    }

    fn pruned_entry() -> AuditEntry {
        AuditEntry::new(
            t0(),
            &domain::Actor::system(domain::SystemTask::Prune),
            domain::Resource::Mail,
            domain::AuditAction::Pruned,
        )
    }

    fn gone(repo: &InMemoryMails, id: MailId, since: DateTime<Utc>) {
        repo.0
            .lock()
            .unwrap()
            .current
            .get_mut(&id)
            .unwrap()
            .gone_since = Some(since);
    }

    #[tokio::test]
    async fn prune_checks_its_guards_and_counts_in_the_linked_resync() {
        let resync = InMemoryResync::new();
        let repo = InMemoryMails::with_resync(&resync);
        let a = AccountId::new(1);
        let rf = t0() + TimeDelta::hours(15);
        let old = t0() + TimeDelta::hours(1);
        // Another `gone_since`, and not gone at all.
        let other = store(&repo, "m1", Location::Inbox).await;
        gone(&repo, other, t0());
        assert!(!repo.prune(other, old, rf, pruned_entry()).await.unwrap());
        let back = store(&repo, "m2", Location::Inbox).await;
        assert!(!repo.prune(back, old, rf, pruned_entry()).await.unwrap());
        // Pending.
        let pending = NewMail {
            action: Some(domain::PlannedAction::Junk),
            action_status: Some(ActionStatus::Pending),
            action_origin: domain::ActionOrigin::ClaudeDecision,
            ..new_mail("m3", Location::Inbox)
        };
        let Inserted::Stored(pending) = repo.insert(pending, None).await.unwrap() else {
            panic!("not stored");
        };
        gone(&repo, pending, old);
        assert!(!repo.prune(pending, old, rf, pruned_entry()).await.unwrap());
        // Touched at `reconcile_from`.
        let touched = store(&repo, "m4", Location::Inbox).await;
        repo.0
            .lock()
            .unwrap()
            .current
            .get_mut(&touched)
            .unwrap()
            .touched_at = Some(rf);
        gone(&repo, touched, old);
        assert!(!repo.prune(touched, old, rf, pruned_entry()).await.unwrap());
        assert_eq!(repo.rows().len(), 4);
        assert!(repo.audit().is_empty());
        assert_eq!(repo.pruned_total(a), 0);

        // Touched before: removed, audited, counted where the resync
        // reports it once a run wrote a status.
        let later = rf + TimeDelta::hours(1);
        assert!(
            repo.prune(touched, old, later, pruned_entry())
                .await
                .unwrap()
        );
        assert!(repo.now(touched).is_none());
        assert_eq!(repo.rows().len(), 3);
        assert_eq!(repo.audit(), vec![pruned_entry()]);
        assert_eq!(repo.pruned_total(a), 1);
        assert_eq!(resync.get(a).await.unwrap().prune, None);
        let state = domain::PruneState {
            status: domain::PruneStatus::Done,
            at: later,
            kept: 3,
            missing: 1,
            removed: 1,
            waiting: 0,
            accepted: None,
            total: 0,
        };
        resync.pruned(a, &state, false).await.unwrap();
        assert_eq!(resync.get(a).await.unwrap().prune.unwrap().total, 1);
        // Not linked: the mails keep their own count.
        let alone = InMemoryMails::new();
        let id = store(&alone, "m1", Location::Inbox).await;
        gone(&alone, id, old);
        assert!(alone.prune(id, old, rf, pruned_entry()).await.unwrap());
        assert_eq!(alone.pruned_total(a), 1);
        assert_eq!(repo.pruned_total(a), 1);
    }

    #[tokio::test]
    async fn mark_gone_sets_once_and_checks_lock_state() {
        let repo = InMemoryMails::new();
        let id = store(&repo, "m1", Location::Inbox).await;
        repo.set_lock(id, false, true);
        assert!(!repo.mark_gone(id, t0(), (false, false)).await.unwrap());
        assert_eq!(repo.now(id).unwrap().gone_since, None);
        assert!(repo.mark_gone(id, t0(), (false, true)).await.unwrap());
        assert_eq!(repo.now(id).unwrap().gone_since, Some(t0()));
        let later = t0() + TimeDelta::hours(1);
        assert!(!repo.mark_gone(id, later, (false, true)).await.unwrap());
        assert_eq!(repo.now(id).unwrap().gone_since, Some(t0()));
        assert!(repo.audit().is_empty());
    }

    fn received(repo: &InMemoryMails, id: MailId) -> DateTime<Utc> {
        let state = repo.0.lock().unwrap();
        let (_, mail, _) = state
            .rows
            .iter()
            .find(|(row_id, _, _)| *row_id == id)
            .unwrap();
        mail.meta.received_at
    }

    #[tokio::test]
    async fn repair_received_at_rewrites_only_a_row_outside_the_bounds() {
        let repo = InMemoryMails::new();
        let fixed = Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap();
        let floor = domain::received_floor();
        let ceiling = Utc.with_ymd_and_hms(2026, 6, 1, 0, 0, 0).unwrap();
        let broken = NewMail {
            meta: MailMeta {
                received_at: DateTime::<Utc>::UNIX_EPOCH,
                ..new_mail("m1", Location::Inbox).meta
            },
            ..new_mail("m1", Location::Inbox)
        };
        let Inserted::Stored(broken) = repo.insert(broken, None).await.unwrap() else {
            panic!("not stored");
        };
        assert!(
            repo.repair_received_at(broken, fixed, floor, ceiling)
                .await
                .unwrap()
        );
        assert_eq!(received(&repo, broken), fixed);
        let plausible = NewMail {
            meta: MailMeta {
                received_at: Utc.with_ymd_and_hms(2025, 12, 31, 0, 0, 0).unwrap(),
                ..new_mail("m2", Location::Inbox).meta
            },
            ..new_mail("m2", Location::Inbox)
        };
        let Inserted::Stored(plausible) = repo.insert(plausible, None).await.unwrap() else {
            panic!("not stored");
        };
        assert!(
            !repo
                .repair_received_at(plausible, fixed, floor, ceiling)
                .await
                .unwrap()
        );
        assert_eq!(
            received(&repo, plausible),
            Utc.with_ymd_and_hms(2025, 12, 31, 0, 0, 0).unwrap()
        );
        let future = NewMail {
            meta: MailMeta {
                received_at: Utc.with_ymd_and_hms(2026, 7, 1, 0, 0, 0).unwrap(),
                ..new_mail("m3", Location::Inbox).meta
            },
            ..new_mail("m3", Location::Inbox)
        };
        let Inserted::Stored(future) = repo.insert(future, None).await.unwrap() else {
            panic!("not stored");
        };
        assert!(
            repo.repair_received_at(future, fixed, floor, ceiling)
                .await
                .unwrap()
        );
        assert_eq!(received(&repo, future), fixed);
        assert!(repo.audit().is_empty());
    }

    #[tokio::test]
    async fn pruned_keeps_total_and_accepted_unless_cleared() {
        let repo = InMemoryResync::new();
        let a = AccountId::new(1);
        let entry = pruned_entry();
        assert!(!repo.accept_prune(a, 40, entry.clone()).await.unwrap());
        let suspended = domain::PruneState {
            status: domain::PruneStatus::Suspended,
            at: t0(),
            kept: 200,
            missing: 40,
            removed: 0,
            waiting: 0,
            accepted: Some(7),
            total: 9,
        };
        repo.start(a, t0()).await.unwrap();
        repo.pruned(a, &suspended, false).await.unwrap();
        // Neither `accepted` nor `total` is written.
        assert_eq!(
            repo.state(a).prune,
            Some(domain::PruneState {
                accepted: None,
                total: 0,
                ..suspended.clone()
            })
        );
        assert!(!repo.accept_prune(a, 39, entry.clone()).await.unwrap());
        assert!(repo.audit().is_empty());
        assert!(repo.accept_prune(a, 40, entry.clone()).await.unwrap());
        assert_eq!(repo.audit(), vec![entry.clone()]);
        assert_eq!(repo.state(a).prune.unwrap().accepted, Some(40));
        // `start` and `done` keep it.
        repo.done(a, t0(), None).await.unwrap();
        repo.start(a, t0()).await.unwrap();
        assert_eq!(repo.state(a).prune.unwrap().accepted, Some(40));
        let done = domain::PruneState {
            status: domain::PruneStatus::Done,
            ..suspended.clone()
        };
        repo.pruned(a, &done, false).await.unwrap();
        assert_eq!(repo.state(a).prune.unwrap().accepted, Some(40));
        assert!(!repo.accept_prune(a, 40, entry).await.unwrap());
        assert_eq!(repo.audit().len(), 1);
        repo.pruned(a, &done, true).await.unwrap();
        assert_eq!(repo.state(a).prune.unwrap().accepted, None);
        // `set` round-trips, total included.
        let state = ResyncState {
            prune: Some(suspended.clone()),
            ..ResyncState::default()
        };
        repo.set(a, state.clone());
        assert_eq!(repo.get(a).await.unwrap(), state);
    }
}

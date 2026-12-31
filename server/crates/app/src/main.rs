//! Server binary: reads the configuration once, wires the adapters into
//! the use cases and serves the HTTP API.

mod cli;
mod config;
mod env;
mod history;
mod logs;
mod mail_events;
mod resync;
mod sync;
mod system;

#[cfg(test)]
mod loops_e2e;
#[cfg(test)]
mod test_logs;

use std::collections::BTreeSet;
use std::fs::DirBuilder;
use std::path::Path;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use application::mail::{MailConnectorEntry, MailConnectors};
use application::{
    ClassifierGate, CreatePairingCode, Deps, FlushJobEnds, PurgeAudit, RecoverJobs, ResumeRemovals,
    SeedTags, UnsavedJobEnds,
};
use chrono::SecondsFormat;
use claude_api::ClaudeApiClassifier;
use claude_code::ClaudeCodeClassifier;
use cli::Command;
use config::{ClassifierConfig, Config};
use domain::{Actor, Mode, ProviderKind, SystemTask, Tag, TagKey};
use ports::{
    Classifier, Clock, MailConnector, OAuthConnector, PasswordConnector, SettingsRepository,
};
use tracing_subscriber::util::SubscriberInitExt;

#[tokio::main]
async fn main() -> ExitCode {
    // Arguments first: a typo must not create the data directory.
    let command = match cli::parse(std::env::args_os().skip(1)) {
        Ok(command) => command,
        Err(message) => {
            eprintln!("{message}\n{}", cli::USAGE);
            return ExitCode::from(2);
        }
    };

    let file = match env::read_dotenv(Path::new(".env")) {
        Ok(file) => file,
        Err(err) => {
            eprintln!(".env: {err}");
            return ExitCode::FAILURE;
        }
    };
    let config = match env::load(file, std::env::vars_os()) {
        Ok(config) => config,
        Err(errors) => {
            eprintln!("configuration errors:\n{errors}");
            return ExitCode::FAILURE;
        }
    };

    // Logs go to stderr: stdout holds only what a command prints, such as
    // the two lines of `pair-code`.
    logs::subscriber(&config.log_filter, std::io::stderr).init();

    // Fatal errors go to stderr: a `RUST_LOG` that filters this crate out
    // must not hide why the server stopped.
    if let Err(err) = prepare_dirs(&config) {
        eprintln!("{err}");
        return ExitCode::FAILURE;
    }
    let store = match sqlite::Store::open(config.store.clone()).await {
        Ok(store) => Arc::new(store),
        Err(err) => {
            eprintln!("cannot open the store: {err}");
            return ExitCode::FAILURE;
        }
    };
    let default_mode = default_mode(config.dry_run);
    let startup = startup_mode(store.as_ref(), default_mode).await;
    if let Some(warning) = &startup.warning {
        tracing::warn!("{warning}");
    }
    tracing::info!(
        version = env!("CARGO_PKG_VERSION"),
        mode = startup.effective.map_or("unreadable", |mode| mode.code()),
        dry_run_default = config.dry_run,
        spam_threshold = config.spam.threshold.get(),
        protect_known_senders = config.spam.protect_known_senders,
        gmail = config.gmail.is_some(),
        outlook = config.outlook.is_some(),
        base_url = config.base_url.is_some(),
        archive = ?config.spam.archive.iter().map(|key| key.as_str()).collect::<Vec<_>>(),
        "store ready"
    );
    let clock: Arc<dyn Clock> = Arc::new(system::SystemClock);
    let events = Arc::new(events_memory::MemoryBus::new(events_memory::CAPACITY));
    let classifier = match &config.classifier {
        ClassifierConfig::AnthropicApi(claude) => {
            if claude.api_key.is_none() {
                tracing::warn!("ANTHROPIC_API_KEY is not set: the classifier is unavailable");
            }
            match ClaudeApiClassifier::new(claude.clone(), clock.clone()) {
                Ok(classifier) => Arc::new(classifier) as Arc<dyn Classifier>,
                Err(err) => {
                    eprintln!("{err}");
                    return ExitCode::FAILURE;
                }
            }
        }
        ClassifierConfig::ClaudeCode(claude) => {
            if claude.token.is_none() {
                tracing::warn!("CLAUDE_CODE_OAUTH_TOKEN is not set: the classifier is unavailable");
            }
            let mut claude = claude.clone();
            claude.search_path = search_path(std::env::var("PATH"));
            Arc::new(ClaudeCodeClassifier::new(claude, clock.clone())) as Arc<dyn Classifier>
        }
    };
    let classifier = Arc::new(ClassifierGate::new(
        classifier,
        clock.clone(),
        store.clone(),
        events.clone(),
        config.budget,
    ));
    let mut mail = MailConnectors::default();
    if let Some(gmail) = &config.gmail {
        match gmail::GmailConnector::new(gmail.clone(), clock.clone()) {
            Ok(connector) => {
                let connector = Arc::new(connector);
                mail = mail.with(
                    ProviderKind::Gmail,
                    MailConnectorEntry {
                        connector: connector.clone() as Arc<dyn MailConnector>,
                        oauth: Some(connector as Arc<dyn OAuthConnector>),
                        password: None,
                    },
                );
            }
            Err(err) => {
                eprintln!("{err}");
                return ExitCode::FAILURE;
            }
        }
    }
    if let Some(outlook) = &config.outlook {
        match outlook::OutlookConnector::new(outlook.clone(), clock.clone()) {
            Ok(connector) => {
                let connector = Arc::new(connector);
                mail = mail.with(
                    ProviderKind::Outlook,
                    MailConnectorEntry {
                        connector: connector.clone() as Arc<dyn MailConnector>,
                        oauth: Some(connector as Arc<dyn OAuthConnector>),
                        password: None,
                    },
                );
            }
            Err(err) => {
                eprintln!("{err}");
                return ExitCode::FAILURE;
            }
        }
    }
    // Nothing to configure: each account holds its server.
    let imap = Arc::new(imap_mail::ImapConnector::new(clock.clone()));
    mail = mail.with(
        ProviderKind::Imap,
        MailConnectorEntry {
            connector: imap.clone() as Arc<dyn MailConnector>,
            oauth: None,
            password: Some(imap as Arc<dyn PasswordConnector>),
        },
    );
    let remote_images = match remote_images::HttpRemoteImages::new() {
        Ok(images) => Arc::new(images),
        Err(err) => {
            eprintln!("{err}");
            return ExitCode::FAILURE;
        }
    };
    // Shared by each loop and the waker the use cases call.
    let sync_wake = Arc::new(tokio::sync::Notify::new());
    let resync_wake = Arc::new(tokio::sync::Notify::new());
    let history_wake = Arc::new(tokio::sync::Notify::new());
    let mails_changed = Arc::new(tokio::sync::Notify::new());
    let deps = Deps {
        repo: store.clone(),
        clock,
        secrets: Arc::new(system::OsSecrets),
        jobs: store.clone(),
        events,
        settings: store.clone(),
        tags: store.clone(),
        archive_tags: config.spam.archive.clone(),
        job_ends: Arc::new(UnsavedJobEnds::new()),
        trusted_senders: store.clone(),
        known_senders: store.clone(),
        trusted_config: config.trusted_senders.clone(),
        audit: store.clone(),
        audit_retention: config.audit_retention,
        classifier,
        classifier_spend: store.clone(),
        mail,
        accounts: store.clone(),
        pending: Arc::new(application::PendingAuthorizations::new()),
        sleeper: Arc::new(system::TokioSleeper),
        mails: Arc::new(application::AnnouncedMails::new(
            store.clone(),
            Arc::new(system::NotifyWaker(mails_changed.clone())),
        )),
        moves: Arc::new(application::AnnouncedMoves::new(
            store.clone(),
            Arc::new(system::NotifyWaker(mails_changed.clone())),
        )),
        corrections: Arc::new(application::AnnouncedCorrections::new(
            store.clone(),
            Arc::new(system::NotifyWaker(mails_changed.clone())),
        )),
        mail_queries: store.clone(),
        sanitizer: Arc::new(mail_html::HtmlSanitizer::new()),
        remote_images,
        views: Default::default(),
        attachments: Default::default(),
        codes: Default::default(),
        default_mode,
        follow_up: config.follow_up,
        spam_policy: config.spam.clone(),
        classifier_identity: classifier_identity(&config.classifier),
        mail_failures: Arc::new(application::MailFailures::new()),
        sync_state: store.clone(),
        resync: store.clone(),
        sync_policy: config.sync,
        sync: Arc::default(),
        waker: Arc::new(system::NotifyWaker(sync_wake.clone())),
        resync_waker: Arc::new(system::NotifyWaker(resync_wake.clone())),
        history_waker: Arc::new(system::NotifyWaker(history_wake.clone())),
    };

    let code = match command {
        Command::Serve => {
            serve(
                &config,
                deps,
                sync_wake,
                resync_wake,
                history_wake,
                mails_changed,
            )
            .await
        }
        Command::PairCode => pair_code(deps).await,
    };
    store.close().await;
    code
}

/// The mode in effect at startup and the warning to log, if any.
#[derive(Debug, PartialEq, Eq)]
struct StartupMode {
    /// `None` when the stored mode cannot be read.
    effective: Option<Mode>,
    warning: Option<String>,
}

/// `DRY_RUN` gives the mode in effect until one is stored.
fn default_mode(dry_run: bool) -> Mode {
    if dry_run { Mode::DryRun } else { Mode::Active }
}

/// Reads the stored mode once, to tell the operator when it overrides
/// `DRY_RUN` or cannot be read. The server starts in every case.
async fn startup_mode(settings: &dyn SettingsRepository, default: Mode) -> StartupMode {
    match settings.mode().await {
        Err(err) => StartupMode {
            effective: None,
            warning: Some(format!(
                "the stored mode cannot be read ({err}): mails will not be processed \
                 until a PUT /api/v1/settings/mode replaces it"
            )),
        },
        Ok(None) => StartupMode {
            effective: Some(default),
            warning: None,
        },
        Ok(Some(stored)) => StartupMode {
            effective: Some(stored),
            warning: (stored != default).then(|| {
                format!(
                    "the stored mode is {} but DRY_RUN gives {}: the stored mode wins, \
                     change it through PUT /api/v1/settings/mode",
                    stored.code(),
                    default.code()
                )
            }),
        },
    }
}

async fn serve(
    config: &Config,
    deps: Deps,
    sync_wake: Arc<tokio::sync::Notify>,
    resync_wake: Arc<tokio::sync::Notify>,
    history_wake: Arc<tokio::sync::Notify>,
    mails_changed: Arc<tokio::sync::Notify>,
) -> ExitCode {
    let listener = match tokio::net::TcpListener::bind(config.listen_addr).await {
        Ok(listener) => listener,
        Err(err) => {
            eprintln!(
                "LISTEN_ADDR: cannot listen on {}: {err}",
                config.listen_addr
            );
            return ExitCode::FAILURE;
        }
    };
    // After binding: a second server started by mistake on the same data
    // directory fails to bind and leaves the live server's jobs alone.
    // Before serving: what was running died with the previous process.
    match RecoverJobs::new(deps.clone()).execute().await {
        Ok(recovered) => tracing::info!(
            interrupted = recovered.interrupted,
            deleted = recovered.deleted,
            "jobs recovered"
        ),
        Err(err) => {
            eprintln!("cannot recover the jobs: {err}");
            return ExitCode::FAILURE;
        }
    }
    // After `RecoverJobs`: the removals the previous process left half
    // done restart as new jobs.
    match resume_removals(&deps).await {
        Ok(0) => {}
        Ok(resumed) => tracing::info!(resumed, "account removals resumed"),
        Err(err) => {
            eprintln!("cannot resume the account removals: {err}");
            return ExitCode::FAILURE;
        }
    }
    // A failed purge only leaves old entries for the next run.
    purge_audit_at_startup(&deps).await;
    match SeedTags::new(deps.clone()).execute().await {
        Ok(true) => tracing::info!("tags seeded"),
        Ok(false) => {}
        Err(err) => {
            eprintln!("cannot seed the tags: {err}");
            return ExitCode::FAILURE;
        }
    }
    match deps.tags.list().await {
        Ok(tags) => {
            let missing = missing_archive_tags(&deps.archive_tags, &tags);
            for key in &missing {
                eprintln!(
                    "ARCHIVE_CATEGORIES: {:?} is not a tag; create the tag first, then add it here",
                    key.as_str()
                );
            }
            if !missing.is_empty() {
                return ExitCode::FAILURE;
            }
        }
        Err(err) => {
            eprintln!("cannot list the tags: {err}");
            return ExitCode::FAILURE;
        }
    }
    // Before the "listening" record and the first answer: whoever sees the
    // server ready may stop it at once, and must get a clean stop.
    let stop_asked = shutdown_signal();
    // Not `listen_addr`: with port 0, the system chose the port.
    let addr = listener.local_addr().unwrap_or(config.listen_addr);
    tracing::info!(%addr, "listening");
    // Kept alive for the server's lifetime: dropping it would end the
    // streams. The graceful shutdown sends `true` on it first, so open
    // `/events` streams end and the server can finish.
    let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
    if let Some(dir) = &config.client_dir {
        tracing::info!(client_dir = %dir.display(), "serving the web client");
    }
    // After `SeedTags` and the resumed removals: the first cycle and the
    // first resync round run at once, and see the tags and the accounts
    // as they now stand.
    let sync = sync::spawn_sync(deps.clone(), sync_wake, shutdown_rx.clone());
    let resync = resync::spawn_resync(deps.clone(), resync_wake, shutdown_rx.clone());
    let history = history::spawn_history(deps.clone(), history_wake, shutdown_rx.clone());
    let retry = tokio::spawn(retry_job_ends(deps.clone(), JOB_ENDS_RETRY));
    let purge = tokio::spawn(purge_audit_daily(deps.clone(), AUDIT_PURGE_PERIOD));
    let announce = tokio::spawn(mail_events::announce(mails_changed, deps.events.clone()));
    let drop_links = tokio::spawn(drop_expired_links(deps.clone(), LINKS_PERIOD));
    let app = http_api::router_with_client(
        http_api::AppState::new(deps.clone(), shutdown_rx),
        config.client_dir.clone().map(http_api::ClientDir::new),
    );
    let served = axum::serve(listener, app)
        .with_graceful_shutdown(async move {
            stop_asked.await;
            let _ = shutdown_tx.send(true);
        })
        .await;
    purge.abort();
    drop_links.abort();
    // The streams are closed: nobody is left to hear of a change.
    announce.abort();
    // Not aborted: each loop ends its wait, or gives the cycle or round
    // under way its grace (`sync::STOP_GRACE`) to finish the mails in
    // flight; both graces run at once. Before the last flush of the job
    // ends, so that a sync or resync job's end is in it.
    let (sync, resync, history) = tokio::join!(sync, resync, history);
    if sync.is_err() {
        tracing::warn!("the sync loop panicked");
    }
    if resync.is_err() {
        tracing::warn!("the resync loop panicked");
    }
    if history.is_err() {
        tracing::warn!("the history loop panicked");
    }
    stop_retrying_job_ends(&retry, deps).await;
    match served {
        Ok(()) => {
            tracing::info!("stopped");
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("server error: {err}");
            ExitCode::FAILURE
        }
    }
}

/// Spawns a new `account_removal` job for each account the previous
/// process was removing, and returns how many. The tasks end on their own;
/// a failed one leaves its account hidden until the next start.
async fn resume_removals(deps: &Deps) -> Result<usize, ports::RepositoryError> {
    let works = ResumeRemovals::new(deps.clone()).execute().await?;
    let resumed = works.len();
    for work in works {
        tokio::spawn(work);
    }
    Ok(resumed)
}

/// The engine and model recorded with every classification.
fn classifier_identity(config: &ClassifierConfig) -> domain::ClassifierIdentity {
    let (engine, model, effort) = match config {
        ClassifierConfig::AnthropicApi(c) => (
            domain::ClassifierEngine::Api,
            c.model.as_str(),
            c.effort.as_str(),
        ),
        ClassifierConfig::ClaudeCode(c) => (
            domain::ClassifierEngine::ClaudeCode,
            c.model.as_str(),
            c.effort.as_str(),
        ),
    };
    domain::ClassifierIdentity {
        engine,
        model: model.to_owned(),
        effort: Some(effort.to_owned()),
    }
}

/// The keys of `archive` that no tag has: archiving them would never match.
fn missing_archive_tags(archive: &BTreeSet<TagKey>, tags: &[Tag]) -> Vec<TagKey> {
    archive
        .iter()
        .filter(|key| !tags.iter().any(|tag| &tag.key == *key))
        .cloned()
        .collect()
}

/// How often [`retry_job_ends`] writes the job ends the store refused.
const JOB_ENDS_RETRY: Duration = Duration::from_secs(30);

/// Writes the job ends the store refused again, every `period` (the first
/// time one `period` after the start), until the task is aborted.
async fn retry_job_ends(deps: Deps, period: Duration) {
    let flush = FlushJobEnds::new(deps);
    let mut ticks = tokio::time::interval_at(tokio::time::Instant::now() + period, period);
    ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        ticks.tick().await;
        flush.execute().await;
    }
}

/// How often [`drop_expired_links`] frees the files whose link has ended.
const LINKS_PERIOD: Duration = Duration::from_secs(30);

/// Frees the files of mails whose link has ended, every `period`, until the
/// task is aborted: a file does not wait in memory for the next request.
async fn drop_expired_links(deps: Deps, period: Duration) {
    let mut ticks = tokio::time::interval_at(tokio::time::Instant::now() + period, period);
    ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        ticks.tick().await;
        deps.attachments.drop_expired(deps.clock.now());
    }
}

/// Purges the audit log once, at startup. A failure is logged and does not
/// stop the start: the old entries wait for the next purge.
async fn purge_audit_at_startup(deps: &Deps) {
    match PurgeAudit::new(deps.clone()).execute().await {
        Ok(deleted) => tracing::info!(deleted, "audit purged"),
        Err(err) => tracing::warn!(error = %err, "cannot purge the audit log"),
    }
}

/// How often [`purge_audit_daily`] deletes the audit entries past their retention.
const AUDIT_PURGE_PERIOD: Duration = Duration::from_secs(24 * 60 * 60);

/// Purges the audit log every `period` (the first time one `period` after
/// the start: `serve` purges once at startup), until the task is aborted.
/// A failure is logged and the next tick tries again.
async fn purge_audit_daily(deps: Deps, period: Duration) {
    let purge = PurgeAudit::new(deps);
    let mut ticks = tokio::time::interval_at(tokio::time::Instant::now() + period, period);
    ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        ticks.tick().await;
        match purge.execute().await {
            Ok(deleted) => tracing::info!(deleted, "audit purged"),
            Err(err) => tracing::warn!(error = %err, "cannot purge the audit log"),
        }
    }
}

/// Stops the `retry` task, then tries the refused job ends once more,
/// whatever ended the server. Returns how many are still unsaved: they are
/// lost, and found `interrupted` at the next start.
async fn stop_retrying_job_ends(retry: &tokio::task::JoinHandle<()>, deps: Deps) -> usize {
    retry.abort();
    let unsaved = FlushJobEnds::new(deps).execute().await;
    if unsaved > 0 {
        tracing::warn!(unsaved, "job ends lost: marked interrupted at next start");
    }
    unsaved
}

async fn pair_code(deps: Deps) -> ExitCode {
    match CreatePairingCode::new(deps)
        .execute(&Actor::system(SystemTask::Cli), None)
        .await
    {
        Ok(created) => {
            println!("Pairing code: {}", created.code);
            println!(
                "Valid until {} (10 minutes, single use).",
                created
                    .expires_at
                    .to_rfc3339_opts(SecondsFormat::Secs, true)
            );
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("cannot create the pairing code: {err}");
            ExitCode::FAILURE
        }
    }
}

/// Resolves on SIGINT or SIGTERM. On Unix, the handlers are installed by
/// the call itself, not by the first poll of the future.
fn shutdown_signal() -> impl Future<Output = ()> {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut term = signal(SignalKind::terminate()).expect("install the SIGTERM handler");
        let mut int = signal(SignalKind::interrupt()).expect("install the SIGINT handler");
        async move {
            tokio::select! {
                _ = term.recv() => {}
                _ = int.recv() => {}
            }
        }
    }
    #[cfg(not(unix))]
    async {
        let _ = tokio::signal::ctrl_c().await;
    }
}

/// The `PATH` the Claude Code CLI gets: the server's own. Unset or not
/// valid UTF-8 gives none.
fn search_path(var: Result<String, std::env::VarError>) -> Option<String> {
    match var {
        Ok(path) => Some(path),
        Err(std::env::VarError::NotUnicode(_)) => {
            tracing::warn!("PATH is not valid UTF-8: the Claude Code CLI gets no PATH");
            None
        }
        Err(std::env::VarError::NotPresent) => None,
    }
}

/// Creates `path` and its missing parents, mode `0700` on Unix.
fn create_private_dir(path: &Path) -> std::io::Result<()> {
    let mut builder = DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(path)
}

/// Creates `DATA_DIR` (mode `0700`) when missing and checks that the key
/// file has a directory to live in. With the `claude-code` backend, also
/// creates the CLI's home under it (mode `0700`). An existing `DATA_DIR` keeps its
/// permissions. The store creates the files themselves.
fn prepare_dirs(config: &Config) -> Result<(), String> {
    let data_dir = &config.data_dir;
    if !data_dir.exists() {
        create_private_dir(data_dir)
            .map_err(|err| format!("DATA_DIR: cannot create {}: {err}", data_dir.display()))?;
    }
    if !data_dir.is_dir() {
        return Err(format!(
            "DATA_DIR: {} is not a directory",
            data_dir.display()
        ));
    }
    if let ClassifierConfig::ClaudeCode(claude) = &config.classifier {
        create_private_dir(&claude.home)
            .map_err(|err| format!("cannot create {}: {err}", claude.home.display()))?;
    }
    // A bare file name has an empty parent: the working directory.
    let key_dir = match config.store.key_file.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    };
    if !key_dir.is_dir() {
        return Err(format!(
            "KEY_FILE: the directory {} does not exist",
            key_dir.display()
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;

    use application::testing::{
        FixedClock, InMemoryDevices, InMemoryJobs, InMemoryKnownSenders, InMemorySettings,
        InMemoryTags, InMemoryTrustedSenders, RecordingBus, SeqSecrets,
    };
    use application::{GetJob, StartJob};
    use chrono::TimeZone;
    use domain::{JobId, JobKind, JobStatus, default_tags};
    use ports::JobRepository;

    use super::*;
    use crate::config::Config;

    fn keys(names: &[&str]) -> BTreeSet<TagKey> {
        names
            .iter()
            .map(|name| TagKey::from_stored(name).unwrap())
            .collect()
    }

    #[test]
    fn dry_run_maps_to_default_mode() {
        assert_eq!(default_mode(true), Mode::DryRun);
        assert_eq!(default_mode(false), Mode::Active);
    }

    #[tokio::test]
    async fn startup_mode_is_the_default_when_none_stored() {
        let settings = InMemorySettings::new();
        let startup = startup_mode(&settings, Mode::DryRun).await;
        assert_eq!(startup.effective, Some(Mode::DryRun));
        assert_eq!(startup.warning, None);
    }

    #[tokio::test]
    async fn startup_warns_when_stored_mode_differs() {
        let settings = InMemorySettings::new();
        settings.store_mode(Mode::Active);
        let startup = startup_mode(&settings, Mode::DryRun).await;
        assert_eq!(startup.effective, Some(Mode::Active));
        let warning = startup.warning.unwrap();
        assert!(warning.contains("active") && warning.contains("dry_run"));
        assert!(warning.contains("stored mode wins"));
        assert!(warning.contains("PUT /api/v1/settings/mode"));
    }

    #[tokio::test]
    async fn startup_does_not_warn_when_stored_mode_equals_default() {
        let settings = InMemorySettings::new();
        settings.store_mode(Mode::DryRun);
        let startup = startup_mode(&settings, Mode::DryRun).await;
        assert_eq!(startup.effective, Some(Mode::DryRun));
        assert_eq!(startup.warning, None);
    }

    #[tokio::test]
    async fn startup_warns_when_stored_mode_is_unreadable() {
        let settings = InMemorySettings::new();
        settings.store_raw_mode("garbage");
        let startup = startup_mode(&settings, Mode::DryRun).await;
        assert_eq!(startup.effective, None);
        let warning = startup.warning.unwrap();
        assert!(warning.contains("cannot be read"));
        assert!(warning.contains("PUT /api/v1/settings/mode"));
    }

    #[test]
    fn missing_archive_tags_empty_when_every_key_is_a_tag() {
        assert!(missing_archive_tags(&keys(&["newsletter"]), &default_tags()).is_empty());
    }

    #[test]
    fn missing_archive_tags_lists_the_keys_that_are_no_tag() {
        let missing = missing_archive_tags(&keys(&["newsletter", "invoices"]), &default_tags());
        assert_eq!(missing, keys(&["invoices"]).into_iter().collect::<Vec<_>>());
    }

    /// `Deps` over in-memory doubles, and the job store to make it fail.
    fn job_deps() -> (Deps, Arc<InMemoryJobs>) {
        let jobs = Arc::new(InMemoryJobs::new());
        let deps = Deps {
            repo: Arc::new(InMemoryDevices::new()),
            clock: Arc::new(FixedClock::new(
                chrono::Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap(),
            )),
            secrets: Arc::new(SeqSecrets::new()),
            jobs: jobs.clone(),
            events: Arc::new(RecordingBus::new()),
            settings: Arc::new(InMemorySettings::new()),
            tags: Arc::new(InMemoryTags::new()),
            archive_tags: Default::default(),
            job_ends: Arc::new(UnsavedJobEnds::new()),
            trusted_senders: Arc::new(InMemoryTrustedSenders::new()),
            known_senders: Arc::new(InMemoryKnownSenders::with(&[])),
            trusted_config: Default::default(),
            audit: Arc::new(application::testing::InMemoryAudit::new()),
            audit_retention: domain::AuditRetention::DEFAULT,
            classifier: application::testing::idle_gate(),
            classifier_spend: Arc::new(application::testing::InMemoryClassifierSpend::new()),
            mail: application::mail::MailConnectors::default(),
            accounts: application::testing::InMemoryAccounts::new(),
            pending: std::sync::Arc::new(application::PendingAuthorizations::new()),
            sleeper: application::testing::FakeSleeper::new(application::testing::SleepMode::Never),
            mails: application::testing::InMemoryMails::new(),
            moves: application::testing::InMemoryMails::new(),
            corrections: application::testing::InMemoryMails::new(),
            mail_queries: application::testing::InMemoryMailQueries::new(),
            sanitizer: std::sync::Arc::new(application::testing::PlainSanitizer),
            remote_images: application::testing::FakeRemoteImages::new(),
            views: Default::default(),
            attachments: Default::default(),
            codes: Default::default(),
            default_mode: domain::Mode::DryRun,
            follow_up: domain::FollowUpPolicy::default(),
            spam_policy: application::testing::spam_policy(),
            classifier_identity: application::testing::classifier_identity(),
            mail_failures: Default::default(),
            sync_state: application::testing::InMemorySyncState::new(),
            resync: application::testing::InMemoryResync::new(),
            sync_policy: application::testing::sync_policy(),
            sync: Default::default(),
            waker: Arc::new(application::testing::RecordingWaker::new()),
            resync_waker: Arc::new(application::testing::RecordingWaker::new()),
            history_waker: Arc::new(application::testing::RecordingWaker::new()),
        };
        (deps, jobs)
    }

    /// Runs a job to success while the store refuses its end.
    async fn refused_end(deps: &Deps, jobs: &InMemoryJobs) -> JobId {
        let handle = StartJob::new(deps.clone())
            .execute(JobKind::new("labels_sync").unwrap(), None)
            .await
            .unwrap();
        let id = handle.id();
        jobs.fail_writes(true);
        handle.run(|_| async { Ok(()) }).await;
        jobs.fail_writes(false);
        id
    }

    async fn status_in_store(jobs: &InMemoryJobs, id: JobId) -> JobStatus {
        jobs.get(id).await.unwrap().unwrap().status
    }

    /// Lets the spawned task run while the paused clock stands still.
    async fn settle() {
        for _ in 0..10 {
            tokio::task::yield_now().await;
        }
    }

    #[tokio::test(start_paused = true)]
    async fn refused_end_is_written_again_after_one_period() {
        let (deps, jobs) = job_deps();
        let id = refused_end(&deps, &jobs).await;
        let retry = tokio::spawn(retry_job_ends(deps.clone(), JOB_ENDS_RETRY));

        settle().await;
        tokio::time::advance(JOB_ENDS_RETRY - Duration::from_millis(1)).await;
        settle().await;
        assert_eq!(status_in_store(&jobs, id).await, JobStatus::Running);

        tokio::time::advance(Duration::from_millis(1)).await;
        settle().await;
        assert_eq!(status_in_store(&jobs, id).await, JobStatus::Succeeded);
        assert!(deps.job_ends.is_empty());
        retry.abort();
    }

    #[tokio::test(start_paused = true)]
    async fn an_expired_file_leaves_the_memory_at_the_next_period() {
        let (mut deps, _jobs) = job_deps();
        let now = deps.clock.now();
        let clock = Arc::new(FixedClock::new(now));
        deps.clock = clock.clone();
        let file = deps.attachments.keep_for_test(now);
        let dropping = tokio::spawn(drop_expired_links(deps, LINKS_PERIOD));

        settle().await;
        clock.advance(chrono::TimeDelta::minutes(5));
        // Thirty seconds, as written here: a longer period keeps the file
        // in memory past its link.
        tokio::time::advance(Duration::from_millis(29_999)).await;
        settle().await;
        assert!(file.upgrade().is_some());

        tokio::time::advance(Duration::from_millis(1)).await;
        settle().await;
        assert!(file.upgrade().is_none());
        dropping.abort();
    }

    #[tokio::test(start_paused = true)]
    async fn audit_is_purged_once_per_period() {
        let (mut deps, _jobs) = job_deps();
        let audit = Arc::new(application::testing::InMemoryAudit::new());
        deps.audit = audit.clone();
        let purge = tokio::spawn(purge_audit_daily(deps, AUDIT_PURGE_PERIOD));

        settle().await;
        tokio::time::advance(AUDIT_PURGE_PERIOD - Duration::from_millis(1)).await;
        settle().await;
        assert!(audit.entries().is_empty());

        tokio::time::advance(Duration::from_millis(1)).await;
        settle().await;
        assert_eq!(audit.entries().len(), 1);
        purge.abort();
    }

    #[tokio::test]
    async fn startup_purge_records_the_purge() {
        let (mut deps, _jobs) = job_deps();
        let audit = Arc::new(application::testing::InMemoryAudit::new());
        deps.audit = audit.clone();

        purge_audit_at_startup(&deps).await;

        assert_eq!(audit.cutoffs().len(), 1);
        assert_eq!(audit.entries().len(), 1);
    }

    #[tokio::test]
    async fn startup_purge_failure_only_logs() {
        let (mut deps, _jobs) = job_deps();
        let audit = Arc::new(application::testing::InMemoryAudit::new());
        audit.fail_purge(true);
        deps.audit = audit.clone();

        purge_audit_at_startup(&deps).await;

        assert_eq!(audit.cutoffs().len(), 1, "the purge was attempted");
        assert!(audit.entries().is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn daily_purge_keeps_ticking_after_a_failure() {
        let (mut deps, _jobs) = job_deps();
        let audit = Arc::new(application::testing::InMemoryAudit::new());
        audit.fail_purge(true);
        deps.audit = audit.clone();
        let purge = tokio::spawn(purge_audit_daily(deps, AUDIT_PURGE_PERIOD));

        settle().await;
        tokio::time::advance(AUDIT_PURGE_PERIOD).await;
        settle().await;
        tokio::time::advance(AUDIT_PURGE_PERIOD).await;
        settle().await;

        assert_eq!(audit.cutoffs().len(), 2);
        assert!(!purge.is_finished());
        purge.abort();
    }

    #[tokio::test(start_paused = true)]
    async fn stopping_aborts_the_retry_and_writes_the_ends_once_more() {
        let (deps, jobs) = job_deps();
        let id = refused_end(&deps, &jobs).await;
        let retry = tokio::spawn(retry_job_ends(deps.clone(), JOB_ENDS_RETRY));

        assert_eq!(stop_retrying_job_ends(&retry, deps.clone()).await, 0);
        assert_eq!(status_in_store(&jobs, id).await, JobStatus::Succeeded);
        assert!(retry.await.unwrap_err().is_cancelled());
    }

    #[tokio::test]
    async fn stopping_counts_the_ends_still_refused() {
        let (deps, jobs) = job_deps();
        let id = refused_end(&deps, &jobs).await;
        let retry = tokio::spawn(std::future::pending::<()>());
        jobs.fail_writes(true);

        assert_eq!(stop_retrying_job_ends(&retry, deps.clone()).await, 1);
        let kept = GetJob::new(deps).execute(id).await.unwrap().unwrap();
        assert_eq!(kept.status, JobStatus::Succeeded);
        assert_eq!(status_in_store(&jobs, id).await, JobStatus::Running);
    }

    #[tokio::test]
    async fn unfinished_removals_are_resumed_at_start() {
        use domain::{AuditAction, AuditEntry, EmailAddress, Resource};
        use ports::{ProviderCredentials, Secret};

        let (deps, _jobs) = job_deps();
        let now = deps.clock.now();
        let audit = || {
            AuditEntry::new(
                now,
                &Actor::system(SystemTask::Sync),
                Resource::Account,
                AuditAction::Removed,
            )
        };
        let upserted = deps
            .accounts
            .upsert_connected(
                ProviderKind::Gmail,
                &EmailAddress::parse("alice@example.com").unwrap(),
                &ProviderCredentials::new(Secret::new("token-a".to_owned())),
                now,
                audit(),
            )
            .await
            .unwrap();
        let ports::Upserted::Added(id) = upserted else {
            panic!("expected a new account");
        };
        assert!(deps.accounts.begin_removal(id, now, audit()).await.unwrap());
        assert_eq!(deps.accounts.removing().await.unwrap().len(), 1);

        assert_eq!(resume_removals(&deps).await.unwrap(), 1);

        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while !deps.accounts.removing().await.unwrap().is_empty() {
            assert!(
                tokio::time::Instant::now() < deadline,
                "removal not resumed"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(deps.accounts.get(id).await.unwrap().is_none());
    }

    fn config(data_dir: &Path, key_file: Option<&Path>) -> Config {
        let mut vars = std::collections::HashMap::new();
        vars.insert("DATA_DIR".to_owned(), data_dir.display().to_string());
        if let Some(key_file) = key_file {
            vars.insert("KEY_FILE".to_owned(), key_file.display().to_string());
        }
        Config::from_vars(&vars).unwrap()
    }

    #[test]
    fn prepare_dirs_creates_data_dir() {
        let tmp = tempfile::tempdir().unwrap();
        let data_dir = tmp.path().join("nested/data");
        prepare_dirs(&config(&data_dir, None)).unwrap();
        assert!(data_dir.is_dir());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&data_dir).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o700);
        }
    }

    #[test]
    fn search_path_from_the_environment() {
        use std::env::VarError;
        assert_eq!(
            search_path(Ok("/usr/bin".to_owned())).as_deref(),
            Some("/usr/bin")
        );
        assert_eq!(search_path(Err(VarError::NotPresent)), None);
        assert_eq!(
            search_path(Err(VarError::NotUnicode(std::ffi::OsString::from("x")))),
            None
        );
    }

    #[test]
    fn prepare_dirs_creates_claude_code_home() {
        let tmp = tempfile::tempdir().unwrap();
        let data_dir = tmp.path().join("data");
        let mut vars = std::collections::HashMap::new();
        vars.insert("DATA_DIR".to_owned(), data_dir.display().to_string());
        vars.insert("CLASSIFIER_BACKEND".to_owned(), "claude-code".to_owned());
        prepare_dirs(&Config::from_vars(&vars).unwrap()).unwrap();
        let home = data_dir.join("claude-code");
        assert!(home.is_dir());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&home).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o700);
        }
        // The API backend does not need it.
        let other = tmp.path().join("other");
        prepare_dirs(&config(&other, None)).unwrap();
        assert!(!other.join("claude-code").exists());
    }

    #[cfg(unix)]
    #[test]
    fn prepare_dirs_keeps_existing_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let data_dir = tmp.path().join("data");
        fs::create_dir(&data_dir).unwrap();
        fs::set_permissions(&data_dir, fs::Permissions::from_mode(0o755)).unwrap();
        prepare_dirs(&config(&data_dir, None)).unwrap();
        let mode = fs::metadata(&data_dir).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o755);
    }

    #[test]
    fn prepare_dirs_rejects_key_parent_file() {
        let tmp = tempfile::tempdir().unwrap();
        let parent = tmp.path().join("not-a-dir");
        fs::write(&parent, "").unwrap();
        let err = prepare_dirs(&config(
            &tmp.path().join("data"),
            Some(&parent.join("secret.key")),
        ))
        .unwrap_err();
        assert!(err.contains("KEY_FILE"), "{err}");
    }

    #[test]
    fn prepare_dirs_rejects_file() {
        let tmp = tempfile::tempdir().unwrap();
        let data_dir = tmp.path().join("data");
        fs::write(&data_dir, "").unwrap();
        let err = prepare_dirs(&config(&data_dir, None)).unwrap_err();
        assert!(err.contains("DATA_DIR"), "{err}");
    }

    #[test]
    fn prepare_dirs_rejects_missing_key_parent() {
        let tmp = tempfile::tempdir().unwrap();
        let key_file = tmp.path().join("missing/secret.key");
        let err = prepare_dirs(&config(&tmp.path().join("data"), Some(&key_file))).unwrap_err();
        assert!(err.contains("KEY_FILE"), "{err}");
    }

    #[test]
    fn prepare_dirs_accepts_bare_key_file() {
        let tmp = tempfile::tempdir().unwrap();
        prepare_dirs(&config(
            &tmp.path().join("data"),
            Some(Path::new("secret.key")),
        ))
        .unwrap();
    }
}

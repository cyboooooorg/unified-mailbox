//! The server configuration, read once at startup.
//!
//! `Config::from_vars` turns a map of variables (`.env` overlaid by the
//! process environment) into typed values for the crates that need them.
//! An unset variable, or one that is empty once trimmed, takes its
//! default. Every invalid variable is reported, not only the first.

use std::collections::{BTreeSet, HashMap};
use std::fmt;
use std::net::SocketAddr;
use std::ops::RangeInclusive;
use std::path::{Path, PathBuf};
use std::time::Duration;

use classifier_prompt::MaxBodyChars;
use claude_api::{ClaudeApiConfig, ClaudeModel, DEFAULT_BASE_URL, DEFAULT_TIMEOUT, Effort};
use claude_code::ClaudeCodeConfig;
use domain::{
    AuditRetention, Budget, FollowUpPolicy, SpamConfidence, SpamPolicy, SyncPolicy, TagError,
    TagKey, TrustedPattern, TrustedPatternError,
};
use gmail::{GmailConfig, Url};
use outlook::OutlookConfig;
use ports::Secret;
use sqlite::StoreConfig;
use tracing_subscriber::EnvFilter;

const DEFAULT_DATA_DIR: &str = "./data";
const DATABASE_FILE: &str = "unified-mailbox.db";
/// The Claude Code CLI's home, under `DATA_DIR`.
const CLAUDE_CODE_HOME: &str = "claude-code";
const KEY_FILE_NAME: &str = "secret.key";
const DEFAULT_SPAM_THRESHOLD: u8 = 90;
const DEFAULT_LOG_FILTER: &str = "info";
const DEFAULT_LISTEN_ADDR: &str = "127.0.0.1:8000";

/// Every variable [`Config::from_vars`] reads. A process variable of one
/// of these names whose value is not valid UTF-8 is an error, not skipped.
pub const KNOWN_VARIABLES: [&str; 34] = [
    "DATA_DIR",
    "KEY_FILE",
    "DRY_RUN",
    "SPAM_THRESHOLD",
    "PROTECT_KNOWN_SENDERS",
    "ARCHIVE_CATEGORIES",
    "TRUSTED_SENDERS",
    "RUST_LOG",
    "LISTEN_ADDR",
    "CLIENT_DIR",
    "AUDIT_RETENTION_DAYS",
    "CLASSIFIER_BACKEND",
    "CLAUDE_MODEL",
    "CLAUDE_EFFORT",
    "CLAUDE_BUDGET",
    "MAX_BODY_CHARS",
    "ANTHROPIC_API_KEY",
    "CLAUDE_CODE_OAUTH_TOKEN",
    "CLAUDE_CODE_PATH",
    "GOOGLE_CLIENT_ID",
    "GOOGLE_CLIENT_SECRET",
    "MS_CLIENT_ID",
    "MS_CLIENT_SECRET",
    "BASE_URL",
    "POLL_INTERVAL",
    "BACKFILL_DAYS",
    "JUNK_DAYS",
    "INDEX_DAYS",
    "INDEX_PER_CYCLE",
    "RESYNC_INTERVAL_HOURS",
    "LABEL_STALL_HOURS",
    "LABEL_RETRY_DAYS",
    "REPLY_DAYS",
    "FOLLOWUP_DAYS",
];

/// Everything the server reads from its configuration.
#[derive(Clone, Debug)]
pub struct Config {
    /// Holds the database, and the key file unless `KEY_FILE` moves it.
    pub data_dir: PathBuf,
    pub store: StoreConfig,
    pub spam: SpamPolicy,
    /// Addresses and domains trusted from the start; the API cannot remove them.
    pub trusted_senders: BTreeSet<TrustedPattern>,
    pub dry_run: bool,
    /// A `tracing-subscriber` `EnvFilter` directive, already validated.
    pub log_filter: String,
    /// Where the HTTP API listens.
    pub listen_addr: SocketAddr,
    /// The built web client, served outside `/api`; `None` serves the API only.
    pub client_dir: Option<PathBuf>,
    /// How long the audit log keeps an entry.
    pub audit_retention: AuditRetention,
    /// Which classifier backend runs, with its settings.
    pub classifier: ClassifierConfig,
    /// `CLAUDE_BUDGET`: what the classifier may spend per UTC month.
    pub budget: Budget,
    /// The Gmail connector's settings; `None` when `GOOGLE_CLIENT_ID` is unset.
    pub gmail: Option<GmailConfig>,
    /// The Outlook connector's settings; `None` when `MS_CLIENT_ID` is unset.
    pub outlook: Option<OutlookConfig>,
    /// `BASE_URL`, the server's public address; `None` when unset. Gmail and
    /// Outlook get their redirect URI built from it; other features may use
    /// it.
    pub base_url: Option<Url>,
    /// What the sync loop reads, and how often.
    pub sync: SyncPolicy,
    /// When a mail is to reply, or waits for a reply.
    pub follow_up: FollowUpPolicy,
}

/// The classifier backend chosen by `CLASSIFIER_BACKEND`.
#[derive(Clone, Debug)]
pub enum ClassifierConfig {
    /// Claude through the Messages API.
    AnthropicApi(ClaudeApiConfig),
    /// Claude through the Claude Code CLI, on a subscription.
    ClaudeCode(ClaudeCodeConfig),
}

/// One invalid variable.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfigError {
    pub variable: &'static str,
    /// Says what was expected, quoting the value except where it may
    /// hold something to keep out of logs (secrets, `BASE_URL`).
    pub message: String,
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.variable, self.message)
    }
}

/// Every invalid variable, in the order they were checked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfigErrors(pub Vec<ConfigError>);

impl fmt::Display for ConfigErrors {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (i, error) in self.0.iter().enumerate() {
            if i > 0 {
                writeln!(f)?;
            }
            write!(f, "{error}")?;
        }
        Ok(())
    }
}

impl std::error::Error for ConfigErrors {}

impl Config {
    pub fn from_vars(vars: &HashMap<String, String>) -> Result<Config, ConfigErrors> {
        let mut parser = Parser {
            vars,
            errors: Vec::new(),
        };

        let data_dir = parser
            .get("DATA_DIR")
            .map_or_else(|| PathBuf::from(DEFAULT_DATA_DIR), PathBuf::from);
        let key_file = parser
            .get("KEY_FILE")
            .map_or_else(|| data_dir.join(KEY_FILE_NAME), PathBuf::from);
        let dry_run = parser.bool("DRY_RUN", true);
        let threshold = parser.threshold("SPAM_THRESHOLD");
        let protect_known_senders = parser.bool("PROTECT_KNOWN_SENDERS", true);
        let archive = parser.tag_keys("ARCHIVE_CATEGORIES");
        let trusted_senders = parser.trusted_senders("TRUSTED_SENDERS");
        let log_filter = parser.log_filter("RUST_LOG");
        let listen_addr = parser.socket_addr("LISTEN_ADDR", DEFAULT_LISTEN_ADDR);
        let client_dir = parser.client_dir("CLIENT_DIR");
        let audit_retention = parser.audit_retention("AUDIT_RETENTION_DAYS");
        let classifier = parser.classifier(&data_dir);
        let budget = parser.budget("CLAUDE_BUDGET");
        // Checked whenever it is set, even without a feature that needs it.
        let base_url = parser.base_url("BASE_URL");
        let gmail = parser.gmail(base_url.as_ref());
        let outlook = parser.outlook(base_url.as_ref());
        let sync = SyncPolicy {
            poll_interval: Duration::from_secs(u64::from(parser.bounded(
                "POLL_INTERVAL",
                60,
                15..=3600,
            ))),
            backfill_days: parser.bounded("BACKFILL_DAYS", 3, 0..=90),
            junk_days: parser.bounded("JUNK_DAYS", 30, 1..=90),
            index_days: parser.bounded("INDEX_DAYS", 90, 1..=3650),
            index_per_cycle: parser.bounded("INDEX_PER_CYCLE", 200, 1..=5000) as usize,
            // 0 means manual only.
            resync_interval: match parser.bounded("RESYNC_INTERVAL_HOURS", 24, 0..=168) {
                0 => None,
                hours => Some(Duration::from_secs(u64::from(hours) * 3600)),
            },
            label_stall: Duration::from_secs(
                u64::from(parser.bounded("LABEL_STALL_HOURS", 6, 1..=168)) * 3600,
            ),
            label_retry: Duration::from_secs(
                u64::from(parser.bounded("LABEL_RETRY_DAYS", 30, 1..=365)) * 86_400,
            ),
        };
        let follow_up = FollowUpPolicy {
            reply_days: parser.bounded("REPLY_DAYS", 30, 1..=365) as u16,
            followup_days: parser.bounded("FOLLOWUP_DAYS", 3, 1..=30) as u16,
        };

        if !parser.errors.is_empty() {
            return Err(ConfigErrors(parser.errors));
        }
        Ok(Config {
            store: StoreConfig {
                database: data_dir.join(DATABASE_FILE),
                key_file,
            },
            data_dir,
            spam: SpamPolicy {
                threshold,
                archive,
                protect_known_senders,
            },
            trusted_senders,
            dry_run,
            log_filter,
            listen_addr,
            client_dir,
            audit_retention,
            classifier,
            budget,
            gmail,
            outlook,
            base_url,
            sync,
            follow_up,
        })
    }
}

/// Reads variables, collecting errors and returning a fallback so that
/// parsing goes on after an invalid value.
struct Parser<'a> {
    vars: &'a HashMap<String, String>,
    errors: Vec<ConfigError>,
}

impl Parser<'_> {
    /// The trimmed value, or `None` when unset or empty.
    fn get(&self, name: &str) -> Option<&str> {
        debug_assert!(
            KNOWN_VARIABLES.contains(&name),
            "{name} is read but missing from KNOWN_VARIABLES"
        );
        self.vars
            .get(name)
            .map(|value| value.trim())
            .filter(|value| !value.is_empty())
    }

    fn fail(&mut self, variable: &'static str, value: &str, expected: &str) {
        self.errors.push(ConfigError {
            variable,
            message: format!("{value:?} is not {expected}"),
        });
    }

    fn bool(&mut self, name: &'static str, default: bool) -> bool {
        let Some(value) = self.get(name) else {
            return default;
        };
        match value.to_ascii_lowercase().as_str() {
            "true" | "t" | "1" | "yes" | "y" | "on" => true,
            "false" | "f" | "0" | "no" | "n" | "off" => false,
            _ => {
                let value = value.to_owned();
                self.fail(
                    name,
                    &value,
                    "a boolean (true/false, t/f, 1/0, yes/no, y/n, on/off)",
                );
                default
            }
        }
    }

    fn threshold(&mut self, name: &'static str) -> SpamConfidence {
        let default = SpamConfidence::new(DEFAULT_SPAM_THRESHOLD).expect("default within 0..=100");
        let Some(value) = self.get(name) else {
            return default;
        };
        let parsed = value
            .parse::<i64>()
            .ok()
            .and_then(|n| u8::try_from(n).ok())
            .and_then(SpamConfidence::new);
        match parsed {
            Some(threshold) => threshold,
            None => {
                let value = value.to_owned();
                self.fail(name, &value, "an integer from 0 to 100");
                default
            }
        }
    }

    /// An integer within `range`; invalid values report an error and
    /// fall back to `default`.
    fn bounded(&mut self, name: &'static str, default: u32, range: RangeInclusive<u32>) -> u32 {
        let Some(value) = self.get(name) else {
            return default;
        };
        match value.parse::<u32>().ok().filter(|n| range.contains(n)) {
            Some(n) => n,
            None => {
                let value = value.to_owned();
                let expected = format!("an integer from {} to {}", range.start(), range.end());
                self.fail(name, &value, &expected);
                default
            }
        }
    }

    fn audit_retention(&mut self, name: &'static str) -> AuditRetention {
        let Some(value) = self.get(name) else {
            return AuditRetention::DEFAULT;
        };
        match value
            .parse::<u32>()
            .ok()
            .and_then(|n| AuditRetention::new(n).ok())
        {
            Some(retention) => retention,
            None => {
                let value = value.to_owned();
                self.fail(name, &value, "an integer from 1 to 3650");
                AuditRetention::DEFAULT
            }
        }
    }

    fn budget(&mut self, name: &'static str) -> Budget {
        let Some(value) = self.get(name) else {
            return Budget::DEFAULT;
        };
        match value
            .parse::<u32>()
            .ok()
            .and_then(|n| Budget::from_dollars(n).ok())
        {
            Some(budget) => budget,
            None => {
                let value = value.to_owned();
                self.fail(name, &value, "an integer from 0 to 1000");
                Budget::DEFAULT
            }
        }
    }

    /// A comma-separated list of tag keys: items trimmed and lower-cased,
    /// empty items dropped, duplicates collapsed.
    fn tag_keys(&mut self, name: &'static str) -> BTreeSet<TagKey> {
        let Some(value) = self.get(name) else {
            return BTreeSet::new();
        };
        let mut keys = BTreeSet::new();
        let mut invalid = Vec::new();
        for item in value
            .split(',')
            .map(str::trim)
            .filter(|item| !item.is_empty())
        {
            match TagKey::from_stored(&item.to_lowercase()) {
                Ok(key) => {
                    keys.insert(key);
                }
                Err(TagError::ReservedKey) => invalid.push((
                    item.to_owned(),
                    format!(
                        "a tag key: {:?} is reserved for mails the classifier refused",
                        TagKey::RESERVED
                    ),
                )),
                Err(_) => invalid.push((
                    item.to_owned(),
                    "a tag key (lower-case letters and digits, parts joined by '-')".to_owned(),
                )),
            }
        }
        for (item, expected) in invalid {
            self.fail(name, &item, &expected);
        }
        keys
    }

    /// A comma-separated list of trusted senders (addresses or domains):
    /// empty items dropped, duplicates collapsed.
    fn trusted_senders(&mut self, name: &'static str) -> BTreeSet<TrustedPattern> {
        let Some(value) = self.get(name) else {
            return BTreeSet::new();
        };
        let mut patterns = BTreeSet::new();
        let mut invalid = Vec::new();
        for item in value.split(',').filter(|item| !item.trim().is_empty()) {
            match TrustedPattern::parse(item) {
                Ok(pattern) => {
                    patterns.insert(pattern);
                }
                Err(TrustedPatternError::PublicDomain) => invalid.push((
                    item.to_owned(),
                    "an address or a domain: it is a public webmail domain; \
                     trust an address on it instead"
                        .to_owned(),
                )),
                Err(_) => invalid.push((
                    item.to_owned(),
                    "an address or a domain such as example.com".to_owned(),
                )),
            }
        }
        for (item, expected) in invalid {
            self.fail(name, &item, &expected);
        }
        patterns
    }

    /// A socket address with a port, such as `127.0.0.1:8000` or `[::1]:8000`.
    fn socket_addr(&mut self, name: &'static str, default: &str) -> SocketAddr {
        let fallback: SocketAddr = default.parse().expect("default is a socket address");
        let Some(value) = self.get(name) else {
            return fallback;
        };
        if let Ok(addr) = value.parse() {
            return addr;
        }
        let value = value.to_owned();
        self.fail(
            name,
            &value,
            "a socket address with a port, such as 127.0.0.1:8000 or [::1]:8000",
        );
        fallback
    }

    /// A directory holding the built web client, with an `index.html`.
    fn client_dir(&mut self, name: &'static str) -> Option<PathBuf> {
        let value = self.get(name)?.to_owned();
        let path = PathBuf::from(&value);
        let problem = match std::fs::metadata(&path) {
            Err(_) => "does not exist",
            Ok(meta) if !meta.is_dir() => "is not a directory",
            Ok(_) if !path.join("index.html").is_file() => "has no index.html",
            Ok(_) => return Some(path),
        };
        self.errors.push(ConfigError {
            variable: name,
            message: format!("{value:?} {problem}"),
        });
        None
    }

    /// The classifier backend and its settings. The API key is wrapped in
    /// a `Secret` and never quoted in an error.
    fn classifier(&mut self, data_dir: &Path) -> ClassifierConfig {
        let claude_code = match self.get("CLASSIFIER_BACKEND") {
            None | Some("anthropic-api") => false,
            Some("claude-code") => true,
            Some(value) => {
                let value = value.to_owned();
                self.fail(
                    "CLASSIFIER_BACKEND",
                    &value,
                    "a classifier backend (anthropic-api, claude-code)",
                );
                false
            }
        };
        let model = match self.get("CLAUDE_MODEL").map(str::to_owned) {
            None => ClaudeModel::DEFAULT,
            Some(value) => ClaudeModel::from_str_exact(&value).unwrap_or_else(|| {
                let allowed = ClaudeModel::ALL.map(ClaudeModel::as_str).join(", ");
                self.fail(
                    "CLAUDE_MODEL",
                    &value,
                    &format!("a Claude model ({allowed})"),
                );
                ClaudeModel::DEFAULT
            }),
        };
        let effort = match self.get("CLAUDE_EFFORT").map(str::to_owned) {
            None => Effort::DEFAULT,
            Some(value) => Effort::from_str_exact(&value).unwrap_or_else(|| {
                let allowed = Effort::ALL.map(Effort::as_str).join(", ");
                self.fail("CLAUDE_EFFORT", &value, &format!("an effort ({allowed})"));
                Effort::DEFAULT
            }),
        };
        let max_body_chars = match self.get("MAX_BODY_CHARS").map(str::to_owned) {
            None => MaxBodyChars::DEFAULT,
            Some(value) => value
                .parse::<u32>()
                .ok()
                .and_then(MaxBodyChars::new)
                .unwrap_or_else(|| {
                    let expected = format!(
                        "an integer from {} to {}",
                        MaxBodyChars::MIN.get(),
                        MaxBodyChars::MAX.get()
                    );
                    self.fail("MAX_BODY_CHARS", &value, &expected);
                    MaxBodyChars::DEFAULT
                }),
        };
        let api_key = self
            .get("ANTHROPIC_API_KEY")
            .map(str::to_owned)
            .and_then(|key| {
                if key.bytes().all(|b| (0x21..=0x7E).contains(&b)) {
                    Some(Secret::new(key))
                } else {
                    // Never quote the value: it is a secret.
                    self.errors.push(ConfigError {
                        variable: "ANTHROPIC_API_KEY",
                        message: "is not a valid API key (visible ASCII characters only)"
                            .to_owned(),
                    });
                    None
                }
            });
        let token = self
            .get("CLAUDE_CODE_OAUTH_TOKEN")
            .map(str::to_owned)
            .and_then(|token| {
                if token.bytes().all(|b| (0x21..=0x7E).contains(&b)) {
                    Some(Secret::new(token))
                } else {
                    // Never quote the value: it is a secret.
                    self.errors.push(ConfigError {
                        variable: "CLAUDE_CODE_OAUTH_TOKEN",
                        message: "is not a valid token (visible ASCII characters only)".to_owned(),
                    });
                    None
                }
            });
        let program = self.get("CLAUDE_CODE_PATH").map_or_else(
            || PathBuf::from(claude_code::DEFAULT_PROGRAM),
            |value| {
                let path = PathBuf::from(value);
                // A bare name is looked up in `PATH`; a path is fixed now,
                // the CLI runs from another directory.
                if value.contains('/') {
                    std::path::absolute(&path).unwrap_or(path)
                } else {
                    path
                }
            },
        );
        if claude_code {
            return ClassifierConfig::ClaudeCode(ClaudeCodeConfig {
                token,
                program,
                model,
                effort,
                max_body_chars,
                home: std::path::absolute(data_dir.join(CLAUDE_CODE_HOME))
                    .unwrap_or_else(|_| data_dir.join(CLAUDE_CODE_HOME)),
                // Set by `main`, from the process environment.
                search_path: None,
                timeout: claude_code::DEFAULT_TIMEOUT,
            });
        }
        ClassifierConfig::AnthropicApi(ClaudeApiConfig {
            api_key,
            model,
            effort,
            max_body_chars,
            base_url: DEFAULT_BASE_URL.parse().expect("default base URL is valid"),
            timeout: DEFAULT_TIMEOUT,
        })
    }

    /// The Gmail settings; `None` when `GOOGLE_CLIENT_ID` is unset.
    fn gmail(&mut self, base_url: Option<&Url>) -> Option<GmailConfig> {
        let (client_id, secret, redirect_uri) = self.oauth_client(
            "GOOGLE_CLIENT_ID",
            "GOOGLE_CLIENT_SECRET",
            base_url,
            gmail::REDIRECT_PATH,
        )?;
        Some(GmailConfig::new(client_id, secret, redirect_uri))
    }

    /// The Outlook settings; `None` when `MS_CLIENT_ID` is unset.
    fn outlook(&mut self, base_url: Option<&Url>) -> Option<OutlookConfig> {
        let (client_id, secret, redirect_uri) = self.oauth_client(
            "MS_CLIENT_ID",
            "MS_CLIENT_SECRET",
            base_url,
            outlook::REDIRECT_PATH,
        )?;
        Some(OutlookConfig::new(client_id, secret, redirect_uri))
    }

    /// What a provider's OAuth client needs: its id, its secret and the
    /// redirect URI, `base_url` followed by `redirect_path`. `None` when
    /// `id_name` is unset, or after an error. The secret is wrapped in a
    /// `Secret` and never quoted in an error. A missing `BASE_URL` is
    /// reported once, whatever the number of providers that need it.
    fn oauth_client(
        &mut self,
        id_name: &'static str,
        secret_name: &'static str,
        base_url: Option<&Url>,
        redirect_path: &str,
    ) -> Option<(String, Secret, String)> {
        let client_id = self.get(id_name).map(str::to_owned)?;
        let required = format!("is required when {id_name} is set");
        let secret = match self.get(secret_name).map(str::to_owned) {
            None => {
                self.errors.push(ConfigError {
                    variable: secret_name,
                    message: required.clone(),
                });
                None
            }
            Some(secret) if secret.bytes().all(|b| (0x21..=0x7E).contains(&b)) => {
                Some(Secret::new(secret))
            }
            Some(_) => {
                // Never quote the value: it is a secret.
                self.errors.push(ConfigError {
                    variable: secret_name,
                    message: "is not a valid client secret (visible ASCII characters only)"
                        .to_owned(),
                });
                None
            }
        };
        let Some(base_url) = base_url else {
            if !self.errors.iter().any(|e| e.variable == "BASE_URL") {
                self.errors.push(ConfigError {
                    variable: "BASE_URL",
                    message: required,
                });
            }
            return None;
        };
        let redirect_uri = format!("{}{redirect_path}", base_url.as_str().trim_end_matches('/'));
        Some((client_id, secret?, redirect_uri))
    }

    /// The server's public base URL: `https://`, or `http://` on
    /// `localhost` or `127.0.0.1`; no path, query or fragment.
    fn base_url(&mut self, name: &'static str) -> Option<Url> {
        let value = self.get(name)?.to_owned();
        let parsed = Url::parse(&value).ok().filter(|url| {
            let scheme_ok = match url.scheme() {
                "https" => url.host_str().is_some(),
                "http" => matches!(url.host_str(), Some("localhost" | "127.0.0.1")),
                _ => false,
            };
            scheme_ok && url.path() == "/" && url.query().is_none() && url.fragment().is_none()
        });
        if parsed.is_none() {
            // The value is not quoted: a URL may carry a query or a path
            // that should stay out of logs.
            self.errors.push(ConfigError {
                variable: name,
                message: "is not a base URL: expected https://host, or \
                          http://localhost or http://127.0.0.1, with no path, \
                          query or fragment"
                    .to_owned(),
            });
        }
        parsed
    }

    fn log_filter(&mut self, name: &'static str) -> String {
        let Some(value) = self.get(name) else {
            return DEFAULT_LOG_FILTER.to_owned();
        };
        let value = value.to_owned();
        if let Err(err) = EnvFilter::try_new(&value) {
            self.fail(name, &value, &format!("a valid log filter ({err})"));
        }
        value
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeSet, HashMap};
    use std::path::Path;

    use super::*;
    use claude_api::{ClaudeModel, Effort};
    use domain::Cost;

    /// The redirect URI given to Google and the route the http crate
    /// mounts name the same path.
    #[test]
    fn google_redirect_path_is_the_mounted_callback() {
        assert_eq!(gmail::REDIRECT_PATH, http_api::GOOGLE_CALLBACK_PATH);
    }

    #[test]
    fn microsoft_redirect_path_is_the_mounted_callback() {
        assert_eq!(outlook::REDIRECT_PATH, http_api::MICROSOFT_CALLBACK_PATH);
    }

    // The check is a `debug_assert!`: a release build has none.
    #[cfg(debug_assertions)]
    #[test]
    #[should_panic(expected = "NOT_LISTED is read but missing from KNOWN_VARIABLES")]
    fn reading_an_unlisted_variable_fails_in_tests() {
        let vars = HashMap::new();
        let parser = Parser {
            vars: &vars,
            errors: Vec::new(),
        };
        parser.get("NOT_LISTED");
    }

    fn vars(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect()
    }

    fn errors(pairs: &[(&str, &str)]) -> Vec<ConfigError> {
        Config::from_vars(&vars(pairs))
            .expect_err("expected configuration errors")
            .0
    }

    fn assert_defaults(config: &Config) {
        assert_eq!(config.data_dir, Path::new("./data"));
        assert_eq!(
            config.store.database,
            Path::new("./data/unified-mailbox.db")
        );
        assert_eq!(config.store.key_file, Path::new("./data/secret.key"));
        assert!(config.dry_run);
        assert_eq!(config.spam.threshold.get(), 90);
        assert!(config.spam.protect_known_senders);
        assert!(config.spam.archive.is_empty());
        assert!(config.trusted_senders.is_empty());
        assert_eq!(config.log_filter, "info");
        assert_eq!(config.listen_addr, "127.0.0.1:8000".parse().unwrap());
        assert_eq!(config.client_dir, None);
        assert_eq!(config.audit_retention.days(), 30);
        let ClassifierConfig::AnthropicApi(classifier) = &config.classifier else {
            panic!("expected the anthropic-api backend");
        };
        assert_eq!(classifier.model, ClaudeModel::Haiku55);
        assert_eq!(classifier.effort, Effort::Low);
        assert_eq!(classifier.max_body_chars.get(), 2_000);
        assert!(classifier.api_key.is_none());
    }

    fn classifier(config: &Config) -> &ClaudeApiConfig {
        let ClassifierConfig::AnthropicApi(classifier) = &config.classifier else {
            panic!("expected the anthropic-api backend");
        };
        classifier
    }

    fn claude_code(config: &Config) -> &claude_code::ClaudeCodeConfig {
        let ClassifierConfig::ClaudeCode(classifier) = &config.classifier else {
            panic!("expected the claude-code backend");
        };
        classifier
    }

    #[test]
    fn claude_code_backend_parsed() {
        let config = Config::from_vars(&vars(&[
            ("CLASSIFIER_BACKEND", "claude-code"),
            ("CLAUDE_MODEL", "claude-sonnet-5-5"),
            ("CLAUDE_CODE_OAUTH_TOKEN", " test-token-not-real "),
            ("DATA_DIR", "/srv/um"),
        ]))
        .unwrap();
        let classifier = claude_code(&config);
        assert_eq!(classifier.model.as_str(), "claude-sonnet-5-5");
        assert_eq!(
            classifier.token.as_ref().unwrap().expose(),
            "test-token-not-real"
        );
        assert_eq!(classifier.program, Path::new("claude"));
        assert_eq!(classifier.home, Path::new("/srv/um/claude-code"));
        assert_eq!(classifier.timeout, std::time::Duration::from_secs(120));
        assert_eq!(classifier.search_path, None);

        let config = Config::from_vars(&vars(&[
            ("CLASSIFIER_BACKEND", "claude-code"),
            ("CLAUDE_CODE_PATH", "/opt/claude/bin/claude"),
            ("PATH", "/usr/local/bin:/usr/bin"),
        ]))
        .unwrap();
        let classifier = claude_code(&config);
        assert_eq!(classifier.program, Path::new("/opt/claude/bin/claude"));
        // `PATH` is read by `main`, not by the parser.
        assert_eq!(classifier.search_path, None);
        assert!(classifier.token.is_none());
    }

    #[test]
    fn claude_code_paths_are_absolute() {
        let config = Config::from_vars(&vars(&[
            ("CLASSIFIER_BACKEND", "claude-code"),
            ("DATA_DIR", "./data"),
            ("CLAUDE_CODE_PATH", "./bin/claude"),
        ]))
        .unwrap();
        let classifier = claude_code(&config);
        assert!(classifier.home.is_absolute(), "{:?}", classifier.home);
        assert!(classifier.home.ends_with("data/claude-code"));
        assert!(classifier.program.is_absolute(), "{:?}", classifier.program);
        assert!(classifier.program.ends_with("bin/claude"));
        for value in ["claude", "  "] {
            let config = Config::from_vars(&vars(&[
                ("CLASSIFIER_BACKEND", "claude-code"),
                ("CLAUDE_CODE_PATH", value),
            ]))
            .unwrap();
            assert_eq!(
                claude_code(&config).program,
                Path::new("claude"),
                "{value:?}"
            );
        }
    }

    #[test]
    fn invalid_api_key_is_refused_with_the_claude_code_backend() {
        let errs = errors(&[
            ("CLASSIFIER_BACKEND", "claude-code"),
            ("ANTHROPIC_API_KEY", "with space"),
        ]);
        assert_eq!(errs.len(), 1);
        assert_eq!(errs[0].variable, "ANTHROPIC_API_KEY");
    }

    #[test]
    fn blank_token_is_none() {
        let config = Config::from_vars(&vars(&[
            ("CLASSIFIER_BACKEND", "claude-code"),
            ("CLAUDE_CODE_OAUTH_TOKEN", "   "),
        ]))
        .unwrap();
        assert!(claude_code(&config).token.is_none());
    }

    #[test]
    fn token_with_invalid_characters_is_rejected_without_quoting_it() {
        for token in ["abc\u{7f}def", "cl\u{e9}", "with space", "tab\ttoken"] {
            let errs = errors(&[("CLAUDE_CODE_OAUTH_TOKEN", token)]);
            assert_eq!(errs.len(), 1, "{token:?}");
            assert_eq!(errs[0].variable, "CLAUDE_CODE_OAUTH_TOKEN");
            assert_eq!(
                errs[0].message,
                "is not a valid token (visible ASCII characters only)"
            );
            assert!(!format!("{:?} {}", errs[0], errs[0]).contains(token.trim()));
        }
    }

    #[test]
    fn token_never_in_errors_or_debug() {
        let token = "test-token-not-real-0001";
        let pairs = [
            ("CLASSIFIER_BACKEND", "claude-code"),
            ("CLAUDE_CODE_OAUTH_TOKEN", token),
            ("CLAUDE_MODEL", "nope"),
            ("MAX_BODY_CHARS", "1"),
        ];
        for error in errors(&pairs) {
            assert!(!format!("{error:?} {error}").contains(token));
        }
        let config = Config::from_vars(&vars(&pairs[..2])).unwrap();
        assert!(!format!("{config:?}").contains(token));
    }

    #[test]
    fn classifier_values_parsed() {
        let config = Config::from_vars(&vars(&[
            ("CLASSIFIER_BACKEND", " anthropic-api "),
            ("CLAUDE_MODEL", "claude-opus-5-5"),
            ("CLAUDE_EFFORT", "high"),
            ("MAX_BODY_CHARS", "500"),
            ("ANTHROPIC_API_KEY", " test-key-not-real "),
        ]))
        .unwrap();
        let classifier = classifier(&config);
        assert_eq!(classifier.model.as_str(), "claude-opus-5-5");
        assert_eq!(classifier.effort, Effort::High);
        assert_eq!(classifier.max_body_chars.get(), 500);
        assert_eq!(
            classifier.api_key.as_ref().unwrap().expose(),
            "test-key-not-real"
        );
        assert_eq!(classifier.base_url.as_str(), "https://api.anthropic.com/");
        assert_eq!(classifier.timeout, claude_api::DEFAULT_TIMEOUT);
    }

    #[test]
    fn classifier_bounds() {
        for value in ["199", "20001", "abc", "-1"] {
            let errs = errors(&[("MAX_BODY_CHARS", value)]);
            assert_eq!(errs.len(), 1, "{value}");
            assert_eq!(errs[0].variable, "MAX_BODY_CHARS");
            assert!(errs[0].to_string().contains("200 to 20000"), "{}", errs[0]);
        }
        for (value, expected) in [("200", 200), ("20000", 20_000)] {
            let config = Config::from_vars(&vars(&[("MAX_BODY_CHARS", value)])).unwrap();
            assert_eq!(classifier(&config).max_body_chars.get(), expected);
        }
    }

    #[test]
    fn classifier_lists() {
        for (name, value, allowed) in [
            ("CLAUDE_MODEL", "claude-3-haiku", "claude-haiku-5-5"),
            ("CLAUDE_EFFORT", "max", "low"),
            ("CLASSIFIER_BACKEND", "claude-cli", "claude-code"),
        ] {
            let errs = errors(&[(name, value)]);
            assert_eq!(errs.len(), 1, "{name}");
            assert_eq!(errs[0].variable, name);
            assert!(errs[0].message.contains(value), "{}", errs[0]);
            assert!(errs[0].message.contains(allowed), "{}", errs[0]);
        }
    }

    #[test]
    fn key_with_invalid_characters_is_rejected_without_quoting_it() {
        for key in ["abc\u{7f}def", "cl\u{e9}", "with space", "tab\tkey"] {
            let errs = errors(&[("ANTHROPIC_API_KEY", key)]);
            assert_eq!(errs.len(), 1, "{key:?}");
            assert_eq!(errs[0].variable, "ANTHROPIC_API_KEY");
            assert_eq!(
                errs[0].message,
                "is not a valid API key (visible ASCII characters only)"
            );
            assert!(!format!("{:?} {}", errs[0], errs[0]).contains(key.trim()));
        }
    }

    #[test]
    fn max_body_chars_is_trimmed() {
        let config = Config::from_vars(&vars(&[("MAX_BODY_CHARS", " 500 ")])).unwrap();
        assert_eq!(classifier(&config).max_body_chars.get(), 500);
    }

    #[test]
    fn blank_key_is_none() {
        let config = Config::from_vars(&vars(&[("ANTHROPIC_API_KEY", "   ")])).unwrap();
        assert!(classifier(&config).api_key.is_none());
    }

    #[test]
    fn key_never_in_errors_or_debug() {
        let key = "test-key-not-real-0001";
        let pairs = [
            ("ANTHROPIC_API_KEY", key),
            ("CLAUDE_MODEL", "nope"),
            ("MAX_BODY_CHARS", "1"),
        ];
        for error in errors(&pairs) {
            assert!(!format!("{error:?} {error}").contains(key));
        }
        let config = Config::from_vars(&vars(&pairs[..1])).unwrap();
        assert!(!format!("{config:?}").contains(key));
    }

    #[test]
    fn client_dir_unset_or_empty_is_none() {
        assert_eq!(Config::from_vars(&vars(&[])).unwrap().client_dir, None);
        let config = Config::from_vars(&vars(&[("CLIENT_DIR", "  ")])).unwrap();
        assert_eq!(config.client_dir, None);
    }

    #[test]
    fn client_dir_valid() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("index.html"), "<html></html>").unwrap();
        let value = format!("  {}  ", dir.path().display());
        let config = Config::from_vars(&vars(&[("CLIENT_DIR", &value)])).unwrap();
        assert_eq!(config.client_dir.as_deref(), Some(dir.path()));
    }

    fn assert_client_dir_error(path: &Path, problem: &str) {
        let value = path.display().to_string();
        let errs = errors(&[("CLIENT_DIR", &value)]);
        assert_eq!(errs.len(), 1);
        assert_eq!(errs[0].variable, "CLIENT_DIR");
        assert!(errs[0].message.contains(problem), "{}", errs[0]);
        assert!(errs[0].message.contains(&value), "{}", errs[0]);
    }

    #[test]
    fn client_dir_missing() {
        let dir = tempfile::tempdir().unwrap();
        assert_client_dir_error(&dir.path().join("absent"), "does not exist");
    }

    #[test]
    fn client_dir_is_a_file() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("index.html");
        std::fs::write(&file, "").unwrap();
        assert_client_dir_error(&file, "is not a directory");
    }

    #[test]
    fn client_dir_without_index() {
        let dir = tempfile::tempdir().unwrap();
        assert_client_dir_error(dir.path(), "has no index.html");
    }

    #[test]
    fn listen_addr_parsed() {
        let config = Config::from_vars(&vars(&[("LISTEN_ADDR", " [::1]:9000 ")])).unwrap();
        assert_eq!(config.listen_addr, "[::1]:9000".parse().unwrap());
    }

    #[test]
    fn listen_addr_invalid() {
        for value in [
            "localhost",
            "127.0.0.1",
            "localhost:8000",
            "127.0.0.1:99999",
        ] {
            let errs = errors(&[("LISTEN_ADDR", value)]);
            assert_eq!(errs.len(), 1, "{value}");
            assert_eq!(errs[0].variable, "LISTEN_ADDR");
            assert!(errs[0].to_string().contains(value), "{}", errs[0]);
        }
    }

    #[test]
    fn defaults_when_unset() {
        assert_defaults(&Config::from_vars(&vars(&[])).unwrap());
    }

    #[test]
    fn defaults_when_empty() {
        let config = Config::from_vars(&vars(&[
            ("DATA_DIR", "  "),
            ("KEY_FILE", ""),
            ("DRY_RUN", " "),
            ("SPAM_THRESHOLD", ""),
            ("PROTECT_KNOWN_SENDERS", "  "),
            ("ARCHIVE_CATEGORIES", " "),
            ("RUST_LOG", "  "),
            ("LISTEN_ADDR", " "),
            ("AUDIT_RETENTION_DAYS", " "),
        ]))
        .unwrap();
        assert_defaults(&config);
    }

    #[test]
    fn unknown_variables_ignored() {
        let config = Config::from_vars(&vars(&[
            ("PATH", "/usr/bin"),
            ("HOME", "/home/someone"),
            ("dry_run", "false"),
        ]))
        .unwrap();
        assert!(config.dry_run);
    }

    #[test]
    fn bool_forms() {
        for value in ["true", "TRUE", "1", "yes", "On", "t", "Y"] {
            let config = Config::from_vars(&vars(&[("DRY_RUN", value)])).unwrap();
            assert!(config.dry_run, "{value}");
        }
        for value in ["false", "0", "no", "OFF", "f", "N"] {
            let config = Config::from_vars(&vars(&[("DRY_RUN", value)])).unwrap();
            assert!(!config.dry_run, "{value}");
        }
        let errs = errors(&[("DRY_RUN", "maybe")]);
        assert_eq!(errs.len(), 1);
        assert_eq!(errs[0].variable, "DRY_RUN");
        assert!(errs[0].to_string().contains("maybe"));
    }

    #[test]
    fn protect_known_senders_parsed() {
        let config = Config::from_vars(&vars(&[("PROTECT_KNOWN_SENDERS", "no")])).unwrap();
        assert!(!config.spam.protect_known_senders);
        assert_eq!(
            errors(&[("PROTECT_KNOWN_SENDERS", "nope")])[0].variable,
            "PROTECT_KNOWN_SENDERS"
        );
    }

    #[test]
    fn threshold_bounds() {
        for (value, expected) in [("0", 0), ("100", 100), (" 95 ", 95)] {
            let config = Config::from_vars(&vars(&[("SPAM_THRESHOLD", value)])).unwrap();
            assert_eq!(config.spam.threshold.get(), expected);
        }
        for value in [
            "-1",
            "101",
            "256",
            "-256",
            "99999999999999999999",
            "abc",
            "9.5",
        ] {
            let errs = errors(&[("SPAM_THRESHOLD", value)]);
            assert_eq!(errs.len(), 1, "{value}");
            assert_eq!(errs[0].variable, "SPAM_THRESHOLD");
            assert!(errs[0].to_string().contains(value), "{}", errs[0]);
        }
    }

    #[test]
    fn sync_defaults() {
        let config = Config::from_vars(&vars(&[])).unwrap();
        assert_eq!(config.sync.poll_interval, Duration::from_secs(60));
        assert_eq!(config.sync.backfill_days, 3);
        assert_eq!(config.sync.junk_days, 30);
        assert_eq!(config.sync.index_days, 90);
        assert_eq!(config.sync.index_per_cycle, 200);
        assert_eq!(config.follow_up, FollowUpPolicy::default());
    }

    #[test]
    fn sync_variables_accept_their_bounds_and_refuse_beyond() {
        // (variable, lowest, highest, below, above)
        let cases = [
            ("POLL_INTERVAL", "15", "3600", "14", "3601"),
            ("BACKFILL_DAYS", "0", "90", "-1", "91"),
            ("JUNK_DAYS", "1", "90", "0", "91"),
            ("INDEX_DAYS", "1", "3650", "0", "3651"),
            ("INDEX_PER_CYCLE", "1", "5000", "0", "5001"),
            ("REPLY_DAYS", "1", "365", "0", "366"),
            ("FOLLOWUP_DAYS", "1", "30", "0", "31"),
        ];
        for (name, low, high, below, above) in cases {
            for value in [low, high] {
                let config = Config::from_vars(&vars(&[(name, value)])).unwrap();
                let got = match name {
                    "POLL_INTERVAL" => config.sync.poll_interval.as_secs(),
                    "BACKFILL_DAYS" => u64::from(config.sync.backfill_days),
                    "JUNK_DAYS" => u64::from(config.sync.junk_days),
                    "INDEX_DAYS" => u64::from(config.sync.index_days),
                    "REPLY_DAYS" => u64::from(config.follow_up.reply_days),
                    "FOLLOWUP_DAYS" => u64::from(config.follow_up.followup_days),
                    _ => config.sync.index_per_cycle as u64,
                };
                assert_eq!(got, value.parse::<u64>().unwrap(), "{name}={value}");
            }
            for value in [below, above] {
                let errs = errors(&[(name, value)]);
                assert_eq!(errs.len(), 1, "{name}={value}");
                assert_eq!(errs[0].variable, name);
                let range = format!("from {low} to {high}");
                assert!(errs[0].to_string().contains(&range), "{}", errs[0]);
            }
        }
    }

    #[test]
    fn resync_interval_defaults_to_24_hours() {
        let config = Config::from_vars(&vars(&[])).unwrap();
        assert_eq!(
            config.sync.resync_interval,
            Some(Duration::from_secs(24 * 3600))
        );
        let config = Config::from_vars(&vars(&[("RESYNC_INTERVAL_HOURS", "168")])).unwrap();
        assert_eq!(
            config.sync.resync_interval,
            Some(Duration::from_secs(168 * 3600))
        );
    }

    #[test]
    fn label_stall_defaults_to_6_hours() {
        let config = Config::from_vars(&vars(&[])).unwrap();
        assert_eq!(config.sync.label_stall, Duration::from_secs(6 * 3600));
    }

    #[test]
    fn label_stall_bounds() {
        for (value, hours) in [("1", 1), ("168", 168)] {
            let config = Config::from_vars(&vars(&[("LABEL_STALL_HOURS", value)])).unwrap();
            assert_eq!(config.sync.label_stall, Duration::from_secs(hours * 3600));
        }
        for value in ["0", "169", "abc"] {
            let errs = errors(&[("LABEL_STALL_HOURS", value)]);
            assert_eq!(errs.len(), 1, "{value}");
            assert_eq!(errs[0].variable, "LABEL_STALL_HOURS");
        }
    }

    #[test]
    fn label_retry_defaults_to_30_days() {
        let config = Config::from_vars(&vars(&[])).unwrap();
        assert_eq!(config.sync.label_retry, Duration::from_secs(30 * 86_400));
    }

    #[test]
    fn label_retry_bounds() {
        for (value, days) in [("1", 1), ("365", 365)] {
            let config = Config::from_vars(&vars(&[("LABEL_RETRY_DAYS", value)])).unwrap();
            assert_eq!(config.sync.label_retry, Duration::from_secs(days * 86_400));
        }
        for value in ["0", "366", "abc"] {
            let errs = errors(&[("LABEL_RETRY_DAYS", value)]);
            assert_eq!(errs.len(), 1, "{value}");
            assert_eq!(errs[0].variable, "LABEL_RETRY_DAYS");
        }
    }

    #[test]
    fn resync_interval_zero_is_manual_only() {
        let config = Config::from_vars(&vars(&[("RESYNC_INTERVAL_HOURS", "0")])).unwrap();
        assert_eq!(config.sync.resync_interval, None);
    }

    #[test]
    fn resync_interval_over_168_is_refused() {
        let errs = errors(&[("RESYNC_INTERVAL_HOURS", "169")]);
        assert_eq!(errs.len(), 1);
        assert_eq!(errs[0].variable, "RESYNC_INTERVAL_HOURS");
        assert!(errs[0].to_string().contains("from 0 to 168"), "{}", errs[0]);
    }

    #[test]
    fn resync_interval_not_a_number_is_refused() {
        for value in ["abc", "-1", "1.5"] {
            let errs = errors(&[("RESYNC_INTERVAL_HOURS", value)]);
            assert_eq!(errs.len(), 1, "{value}");
            assert_eq!(errs[0].variable, "RESYNC_INTERVAL_HOURS");
        }
    }

    #[test]
    fn audit_retention_bounds() {
        for (value, expected) in [("1", 1), ("3650", 3650), (" 90 ", 90)] {
            let config = Config::from_vars(&vars(&[("AUDIT_RETENTION_DAYS", value)])).unwrap();
            assert_eq!(config.audit_retention.days(), expected);
        }
        for value in ["0", "3651", "-1", "abc"] {
            let errs = errors(&[("AUDIT_RETENTION_DAYS", value)]);
            assert_eq!(errs.len(), 1, "{value}");
            assert_eq!(errs[0].variable, "AUDIT_RETENTION_DAYS");
            assert!(errs[0].to_string().contains("1 to 3650"), "{}", errs[0]);
        }
    }

    #[test]
    fn claude_budget_bounds() {
        let config = Config::from_vars(&vars(&[])).unwrap();
        assert_eq!(config.budget, Budget::Unlimited);
        for (value, expected) in [
            ("0", Budget::Unlimited),
            (
                "1000",
                Budget::Monthly(Cost::from_nanodollars(1_000_000_000_000)),
            ),
            (
                " 50 ",
                Budget::Monthly(Cost::from_nanodollars(50_000_000_000)),
            ),
        ] {
            let config = Config::from_vars(&vars(&[("CLAUDE_BUDGET", value)])).unwrap();
            assert_eq!(config.budget, expected, "{value}");
        }
        for value in ["1001", "-1", "abc", "1.5"] {
            let errs = errors(&[("CLAUDE_BUDGET", value)]);
            assert_eq!(errs.len(), 1, "{value}");
            assert_eq!(errs[0].variable, "CLAUDE_BUDGET");
            assert!(errs[0].to_string().contains("0 to 1000"), "{}", errs[0]);
        }
    }

    #[test]
    fn archive_categories_normalised() {
        let config = Config::from_vars(&vars(&[(
            "ARCHIVE_CATEGORIES",
            " Newsletter , promotion,,newsletter ",
        )]))
        .unwrap();
        let keys: BTreeSet<&str> = config.spam.archive.iter().map(|k| k.as_str()).collect();
        assert_eq!(keys, BTreeSet::from(["newsletter", "promotion"]));
        for value in ["news letter", "news_letter"] {
            let errs = errors(&[("ARCHIVE_CATEGORIES", value)]);
            assert_eq!(errs.len(), 1, "{value}");
            assert_eq!(errs[0].variable, "ARCHIVE_CATEGORIES");
        }
    }

    #[test]
    fn archive_categories_reserved_key_has_its_own_message() {
        for value in ["unknown", "Unknown"] {
            let errs = errors(&[("ARCHIVE_CATEGORIES", value)]);
            assert_eq!(errs.len(), 1, "{value}");
            assert!(errs[0].to_string().contains("reserved"), "{}", errs[0]);
        }
        let errs = errors(&[("ARCHIVE_CATEGORIES", "newsletter,unknown,a b")]);
        assert_eq!(errs.len(), 2);
        assert!(errs[0].to_string().contains("reserved"), "{}", errs[0]);
        assert!(!errs[1].to_string().contains("reserved"), "{}", errs[1]);
    }

    #[test]
    fn archive_categories_each_bad_item_reported() {
        let errs = errors(&[("ARCHIVE_CATEGORIES", "newsletter,a b,c_d")]);
        assert_eq!(errs.len(), 2);
        assert!(errs[0].to_string().contains("a b"), "{}", errs[0]);
        assert!(errs[1].to_string().contains("c_d"), "{}", errs[1]);
    }

    #[test]
    fn trusted_senders_default_empty() {
        let config = Config::from_vars(&vars(&[])).unwrap();
        assert!(config.trusted_senders.is_empty());
    }

    #[test]
    fn trusted_senders_parsed() {
        let config = Config::from_vars(&vars(&[(
            "TRUSTED_SENDERS",
            " Example.com, friend@gmail.com,,@example.com ",
        )]))
        .unwrap();
        let patterns: BTreeSet<&str> = config.trusted_senders.iter().map(|p| p.as_str()).collect();
        assert_eq!(
            patterns,
            BTreeSet::from(["example.com", "friend@gmail.com"])
        );
    }

    #[test]
    fn trusted_senders_bad_item() {
        let errs = errors(&[("TRUSTED_SENDERS", "example.org,com")]);
        assert_eq!(errs.len(), 1);
        assert_eq!(errs[0].variable, "TRUSTED_SENDERS");
        assert!(errs[0].message.contains("\"com\""), "{}", errs[0]);
        assert!(
            errs[0].message.contains("a domain such as example.com"),
            "{}",
            errs[0]
        );
    }

    #[test]
    fn trusted_senders_public_domain() {
        let errs = errors(&[("TRUSTED_SENDERS", "gmail.com")]);
        assert_eq!(errs.len(), 1);
        assert_eq!(errs[0].variable, "TRUSTED_SENDERS");
        assert!(errs[0].message.contains("\"gmail.com\""), "{}", errs[0]);
        assert!(
            errs[0].message.contains("public webmail domain"),
            "{}",
            errs[0]
        );
    }

    #[test]
    fn key_file() {
        let config = Config::from_vars(&vars(&[("DATA_DIR", "/srv/um")])).unwrap();
        assert_eq!(config.data_dir, Path::new("/srv/um"));
        assert_eq!(config.store.key_file, Path::new("/srv/um/secret.key"));
        assert_eq!(
            config.store.database,
            Path::new("/srv/um/unified-mailbox.db")
        );

        let config = Config::from_vars(&vars(&[
            ("DATA_DIR", "/srv/um"),
            ("KEY_FILE", "/keys/um.key"),
        ]))
        .unwrap();
        assert_eq!(config.store.key_file, Path::new("/keys/um.key"));
        assert_eq!(
            config.store.database,
            Path::new("/srv/um/unified-mailbox.db")
        );
    }

    #[test]
    fn invalid_log_filter() {
        let errs = errors(&[("RUST_LOG", "sqlite=loud")]);
        assert_eq!(errs.len(), 1);
        assert_eq!(errs[0].variable, "RUST_LOG");

        let config = Config::from_vars(&vars(&[("RUST_LOG", "sqlite=debug")])).unwrap();
        assert_eq!(config.log_filter, "sqlite=debug");
    }

    #[test]
    fn gmail_disabled_without_client_id() {
        let config = Config::from_vars(&vars(&[])).unwrap();
        assert!(config.gmail.is_none());
        // The secret is ignored, even when it would be invalid.
        let config = Config::from_vars(&vars(&[
            ("GOOGLE_CLIENT_ID", "   "),
            ("GOOGLE_CLIENT_SECRET", "with space"),
        ]))
        .unwrap();
        assert!(config.gmail.is_none());
    }

    #[test]
    fn invalid_base_url_refused_without_gmail() {
        let errs = errors(&[("BASE_URL", "http://box.example.ts.net")]);
        assert_eq!(errs.len(), 1);
        assert_eq!(errs[0].variable, "BASE_URL");
        let config = Config::from_vars(&vars(&[("BASE_URL", "   ")])).unwrap();
        assert!(config.gmail.is_none());
        assert!(config.base_url.is_none());
    }

    #[test]
    fn base_url_is_kept_without_gmail() {
        let config =
            Config::from_vars(&vars(&[("BASE_URL", "https://box.example.ts.net")])).unwrap();
        assert_eq!(
            config.base_url.unwrap().as_str(),
            "https://box.example.ts.net/"
        );
        assert!(config.gmail.is_none());
    }

    #[test]
    fn gmail_parsed() {
        for base in [
            "https://box.example.ts.net",
            " https://box.example.ts.net/ ",
        ] {
            let config = Config::from_vars(&vars(&[
                ("GOOGLE_CLIENT_ID", " client-id-not-real "),
                ("GOOGLE_CLIENT_SECRET", " secret-not-real "),
                ("BASE_URL", base),
            ]))
            .unwrap();
            let gmail = config.gmail.expect("gmail enabled");
            assert_eq!(gmail.client_id, "client-id-not-real");
            assert_eq!(gmail.client_secret.expose(), "secret-not-real");
            assert_eq!(
                gmail.redirect_uri,
                "https://box.example.ts.net/oauth/google/callback"
            );
        }
        let config = Config::from_vars(&vars(&[
            ("GOOGLE_CLIENT_ID", "client-id-not-real"),
            ("GOOGLE_CLIENT_SECRET", "secret-not-real"),
            ("BASE_URL", "http://localhost:8000"),
        ]))
        .unwrap();
        assert_eq!(
            config.gmail.unwrap().redirect_uri,
            "http://localhost:8000/oauth/google/callback"
        );
    }

    #[test]
    fn gmail_requires_secret_and_base_url() {
        let errs = errors(&[("GOOGLE_CLIENT_ID", "client-id-not-real")]);
        let names: Vec<&str> = errs.iter().map(|e| e.variable).collect();
        assert_eq!(names, ["GOOGLE_CLIENT_SECRET", "BASE_URL"]);
        let errs = errors(&[
            ("GOOGLE_CLIENT_ID", "client-id-not-real"),
            ("GOOGLE_CLIENT_SECRET", "  "),
            ("BASE_URL", "https://box.example.ts.net"),
        ]);
        assert_eq!(errs.len(), 1);
        assert_eq!(errs[0].variable, "GOOGLE_CLIENT_SECRET");
    }

    #[test]
    fn base_url_rules() {
        for value in [
            "http://box.example.ts.net",
            "https://x.example/path",
            "https://x.example/?q=1",
            "https://x.example/#top",
            "ftp://x.example",
            "not a url",
        ] {
            let errs = errors(&[("BASE_URL", value)]);
            assert_eq!(errs.len(), 1, "{value}");
            assert_eq!(errs[0].variable, "BASE_URL");
        }
        for value in [
            "http://localhost:8000",
            "http://127.0.0.1:8000/",
            "https://x.example",
        ] {
            assert!(
                Config::from_vars(&vars(&[("BASE_URL", value)])).is_ok(),
                "{value}"
            );
        }
    }

    #[test]
    fn invalid_base_url_error_names_the_variable_not_the_value() {
        let value = "https://box.example.ts.net/cb?token=value-not-real";
        let errs = errors(&[("BASE_URL", value)]);
        assert_eq!(errs.len(), 1);
        let shown = errs[0].to_string();
        assert!(shown.starts_with("BASE_URL: "), "{shown}");
        assert!(shown.contains("https://"), "says what is expected: {shown}");
        assert!(!shown.contains("value-not-real"), "{shown}");
        assert!(!shown.contains("box.example.ts.net"), "{shown}");
    }

    #[test]
    fn google_secret_never_in_errors_or_debug() {
        let secret = "secret-not-real-0001";
        let pairs = [
            ("GOOGLE_CLIENT_ID", "client-id-not-real"),
            ("GOOGLE_CLIENT_SECRET", secret),
            ("BASE_URL", "https://box.example.ts.net"),
        ];
        let config = Config::from_vars(&vars(&pairs)).unwrap();
        assert!(!format!("{config:?}").contains(secret));

        let bad = "with space";
        let errs = errors(&[
            ("GOOGLE_CLIENT_ID", "client-id-not-real"),
            ("GOOGLE_CLIENT_SECRET", bad),
            ("BASE_URL", "https://box.example.ts.net"),
        ]);
        assert_eq!(errs.len(), 1);
        assert_eq!(errs[0].variable, "GOOGLE_CLIENT_SECRET");
        assert!(!format!("{:?} {}", errs[0], errs[0]).contains(bad));
    }

    #[test]
    fn outlook_is_disabled_without_a_client_id() {
        let config = Config::from_vars(&vars(&[])).unwrap();
        assert!(config.outlook.is_none());
        // The secret is ignored, even when it would be invalid.
        let config = Config::from_vars(&vars(&[
            ("MS_CLIENT_ID", "   "),
            ("MS_CLIENT_SECRET", "with space"),
        ]))
        .unwrap();
        assert!(config.outlook.is_none());
    }

    #[test]
    fn outlook_is_parsed() {
        let config = Config::from_vars(&vars(&[
            ("MS_CLIENT_ID", " client-id-not-real "),
            ("MS_CLIENT_SECRET", " secret-not-real "),
            ("BASE_URL", "https://box.example.ts.net/"),
        ]))
        .unwrap();
        let outlook = config.outlook.expect("outlook enabled");
        assert_eq!(outlook.client_id, "client-id-not-real");
        assert_eq!(outlook.client_secret.expose(), "secret-not-real");
        assert_eq!(
            outlook.redirect_uri,
            "https://box.example.ts.net/oauth/microsoft/callback"
        );
        assert!(config.gmail.is_none());
    }

    #[test]
    fn outlook_requires_its_secret() {
        for secret in [None, Some("  ")] {
            let mut pairs = vec![
                ("MS_CLIENT_ID", "client-id-not-real"),
                ("BASE_URL", "https://box.example.ts.net"),
            ];
            pairs.extend(secret.map(|value| ("MS_CLIENT_SECRET", value)));
            let errs = errors(&pairs);
            assert_eq!(errs.len(), 1);
            assert_eq!(errs[0].variable, "MS_CLIENT_SECRET");
            assert_eq!(errs[0].message, "is required when MS_CLIENT_ID is set");
        }
    }

    #[test]
    fn base_url_is_required_by_either_provider() {
        let errs = errors(&[
            ("GOOGLE_CLIENT_ID", "client-id-not-real"),
            ("GOOGLE_CLIENT_SECRET", "secret-not-real"),
            ("MS_CLIENT_ID", "client-id-not-real"),
            ("MS_CLIENT_SECRET", "secret-not-real"),
        ]);
        assert_eq!(errs.len(), 1);
        assert_eq!(errs[0].variable, "BASE_URL");

        let errs = errors(&[
            ("MS_CLIENT_ID", "client-id-not-real"),
            ("MS_CLIENT_SECRET", "secret-not-real"),
        ]);
        assert_eq!(errs.len(), 1);
        assert_eq!(errs[0].variable, "BASE_URL");
        assert_eq!(errs[0].message, "is required when MS_CLIENT_ID is set");
    }

    #[test]
    fn ms_secret_never_in_errors_or_debug() {
        let secret = "secret-not-real-0002";
        let config = Config::from_vars(&vars(&[
            ("MS_CLIENT_ID", "client-id-not-real"),
            ("MS_CLIENT_SECRET", secret),
            ("BASE_URL", "https://box.example.ts.net"),
        ]))
        .unwrap();
        assert!(!format!("{config:?}").contains(secret));

        let bad = "with space";
        let errs = errors(&[
            ("MS_CLIENT_ID", "client-id-not-real"),
            ("MS_CLIENT_SECRET", bad),
            ("BASE_URL", "https://box.example.ts.net"),
        ]);
        assert_eq!(errs.len(), 1);
        assert_eq!(errs[0].variable, "MS_CLIENT_SECRET");
        assert!(!format!("{:?} {}", errs[0], errs[0]).contains(bad));
    }

    #[test]
    fn all_errors_reported() {
        let err = Config::from_vars(&vars(&[
            ("DRY_RUN", "maybe"),
            ("SPAM_THRESHOLD", "101"),
            ("ARCHIVE_CATEGORIES", "a b"),
        ]))
        .unwrap_err();
        let names: Vec<&str> = err.0.iter().map(|e| e.variable).collect();
        assert_eq!(names, ["DRY_RUN", "SPAM_THRESHOLD", "ARCHIVE_CATEGORIES"]);
        assert_eq!(err.to_string().lines().count(), 3);
    }
}

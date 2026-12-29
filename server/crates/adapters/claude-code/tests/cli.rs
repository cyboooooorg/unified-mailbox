//! The classifier against `tests/fake-claude`, a shell script standing in
//! for the CLI: no test runs the real CLI or reaches the network.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use application::testing::FixedClock;
use chrono::{DateTime, TimeZone, Utc};
use classifier_prompt::{MaxBodyChars, output_schema, render, system_prompt};
use claude_code::{ClaudeCodeClassifier, ClaudeCodeConfig, ClaudeModel, Effort};
use domain::{EmailAddress, Language, default_tags};
use ports::{
    Classifier, ClassifierError, ClassifierOutcome, ClassifyRequest, MailToClassify, Secret,
    SubscriptionUsage, UsageWindow, UsageWindowKind,
};
use tempfile::TempDir;

const TOKEN: &str = "test-oauth-token-not-real";
const MARKER: &str = "UNIQUE-BODY-MARKER";
const PROGRAM: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fake-claude");

const CLASSIFICATION: &str = include_str!("fixtures/classification.jsonl");
const API_KEY_SOURCE: &str = include_str!("fixtures/api_key_source.jsonl");

fn request() -> ClassifyRequest {
    ClassifyRequest {
        mail: MailToClassify {
            sender: Some(EmailAddress::parse("news@example.com").unwrap()),
            sender_name: Some("Example News".into()),
            recipients: vec![EmailAddress::parse("bob@example.com").unwrap()],
            received_at: Utc.with_ymd_and_hms(2026, 3, 1, 7, 55, 0).unwrap(),
            subject: "Invented weekly digest".into(),
            has_unsubscribe: true,
            body: format!("An invented body with {MARKER} inside."),
        },
        tags: default_tags(),
        language: Language::En,
    }
}

fn config(home: &Path) -> ClaudeCodeConfig {
    ClaudeCodeConfig {
        token: Some(Secret::new(TOKEN.into())),
        program: PathBuf::from(PROGRAM),
        model: ClaudeModel::Haiku55,
        effort: Effort::Low,
        max_body_chars: MaxBodyChars::DEFAULT,
        home: home.to_path_buf(),
        search_path: std::env::var("PATH").ok(),
        timeout: Duration::from_secs(30),
    }
}

/// A temporary home holding the given stream and marker files.
fn home(stream: Option<&str>, files: &[(&str, &str)]) -> TempDir {
    let dir = tempfile::tempdir().unwrap();
    if let Some(stream) = stream {
        std::fs::write(dir.path().join("stream.jsonl"), stream).unwrap();
    }
    for (name, content) in files {
        std::fs::write(dir.path().join(name), content).unwrap();
    }
    dir
}

fn now() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, 29, 9, 0, 0).unwrap()
}

fn classifier(config: ClaudeCodeConfig) -> ClaudeCodeClassifier {
    ClaudeCodeClassifier::new(config, Arc::new(FixedClock::new(now())))
}

async fn classify(config: ClaudeCodeConfig) -> Result<ClassifierOutcome, ClassifierError> {
    classifier(config).classify(&request()).await
}

fn read(home: &Path, name: &str) -> String {
    std::fs::read_to_string(home.join(name)).unwrap()
}

fn unavailable_detail(result: Result<ClassifierOutcome, ClassifierError>) -> String {
    match result {
        Err(ClassifierError::Unavailable { detail, .. }) => detail,
        other => panic!("expected Unavailable, got {other:?}"),
    }
}

/// Whether the process the fake wrote in `pid` is still alive.
fn alive(home: &Path) -> bool {
    let pid = read(home, "pid");
    std::process::Command::new("kill")
        .args(["-0", pid.trim()])
        .status()
        .unwrap()
        .success()
}

#[tokio::test]
async fn arguments_and_stdin() {
    let dir = home(Some(CLASSIFICATION), &[]);
    let result = classify(config(dir.path())).await;
    assert!(
        matches!(result, Ok(ClassifierOutcome::Classified { .. })),
        "{result:?}"
    );

    let request = request();
    let system = system_prompt(&request.tags, request.language);
    let schema = serde_json::to_string(&output_schema(&request.tags)).unwrap();
    let expected = [
        "-p",
        "--output-format",
        "stream-json",
        "--verbose",
        "--input-format",
        "text",
        "--model",
        "claude-haiku-5-5",
        "--effort",
        "low",
        "--system-prompt",
        &system,
        "--json-schema",
        &schema,
        "--tools",
        "",
        "--setting-sources",
        "",
        "--strict-mcp-config",
        "--disable-slash-commands",
        "--no-session-persistence",
        "--max-turns",
        "4",
    ];
    let args = read(dir.path(), "args");
    let args: Vec<&str> = args.split_terminator('\0').collect();
    assert_eq!(args, expected);
    assert!(args.iter().all(|arg| !arg.contains(MARKER)));

    assert_eq!(
        read(dir.path(), "stdin"),
        render(&request.mail, MaxBodyChars::DEFAULT)
    );
}

#[tokio::test]
async fn environment_is_cleared() {
    let dir = home(Some(CLASSIFICATION), &[]);
    classify(config(dir.path())).await.unwrap();

    let allowed = [
        "PATH",
        "HOME",
        "CLAUDE_CODE_OAUTH_TOKEN",
        "DISABLE_AUTOUPDATER",
        "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC",
        "PWD",
        "SHLVL",
        "_",
        "OLDPWD",
    ];
    let env = read(dir.path(), "env");
    let vars: Vec<(&str, &str)> = env
        .lines()
        .filter_map(|line| line.split_once('='))
        .collect();
    for (name, _) in &vars {
        assert!(allowed.contains(name), "unexpected variable {name}");
    }
    let value = |name: &str| vars.iter().find(|(n, _)| *n == name).map(|(_, v)| *v);
    assert_eq!(value("CLAUDE_CODE_OAUTH_TOKEN"), Some(TOKEN));
    assert_eq!(value("HOME"), dir.path().to_str());
    let search_path = config(dir.path()).search_path;
    assert_eq!(value("PATH"), search_path.as_deref());
    assert_eq!(value("DISABLE_AUTOUPDATER"), Some("1"));
    assert_eq!(value("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC"), Some("1"));
    assert_eq!(value("ANTHROPIC_API_KEY"), None);
}

#[tokio::test]
async fn nonzero_exit_with_result() {
    let dir = home(Some(CLASSIFICATION), &[("exit", "1")]);
    let result = classify(config(dir.path())).await;
    assert!(
        matches!(result, Ok(ClassifierOutcome::Classified { .. })),
        "{result:?}"
    );
}

#[tokio::test]
async fn nonzero_exit_without_result() {
    let dir = home(None, &[("exit", "1")]);
    let result = classify(config(dir.path())).await;
    assert_eq!(unavailable_detail(result), "claude_code_no_result");
}

#[tokio::test]
async fn timeout_kills_the_child() {
    let dir = home(None, &[("sleep", "")]);
    let mut config = config(dir.path());
    config.timeout = Duration::from_millis(300);
    let started = Instant::now();
    let result = classify(config).await;
    assert!(started.elapsed() < Duration::from_secs(5));
    assert!(matches!(
        &result,
        Err(ClassifierError::Unavailable {
            permanent: false,
            ..
        })
    ));
    assert_eq!(unavailable_detail(result), "claude_code_timeout");
    assert!(!alive(dir.path()));
}

#[tokio::test]
async fn api_key_source_stops_the_run() {
    let dir = home(Some(API_KEY_SOURCE), &[("sleep", "")]);
    let started = Instant::now();
    let result = classify(config(dir.path())).await;
    assert!(started.elapsed() < Duration::from_secs(5));
    assert_eq!(unavailable_detail(result), "claude_code_api_key_source");
    assert!(!alive(dir.path()));
}

#[tokio::test]
async fn missing_program() {
    let dir = home(Some(CLASSIFICATION), &[]);
    let mut config = config(dir.path());
    config.program = dir.path().join("nope");
    assert_eq!(
        unavailable_detail(classify(config).await),
        "claude_code_spawn"
    );
}

#[tokio::test]
async fn no_token_spawns_nothing() {
    let dir = home(Some(CLASSIFICATION), &[]);
    let mut config = config(dir.path());
    config.token = None;
    assert!(matches!(
        classify(config).await,
        Err(ClassifierError::Unavailable { detail, permanent: true, .. })
            if detail == "claude_code_token_missing"
    ));
    assert!(!dir.path().join("ran").exists());
}

#[tokio::test]
async fn empty_tags_spawn_nothing() {
    let dir = home(Some(CLASSIFICATION), &[]);
    let mut request = request();
    request.tags.clear();
    let result = classifier(config(dir.path())).classify(&request).await;
    assert_eq!(
        result,
        Err(ClassifierError::Failed {
            detail: "classifier_no_tags".into()
        })
    );
    assert!(!dir.path().join("ran").exists());
}

#[test]
fn classifier_debug_hides_token() {
    let dir = tempfile::tempdir().unwrap();
    let classifier = classifier(config(dir.path()));
    let debug = format!("{classifier:?}");
    assert!(!debug.contains(TOKEN));
    assert!(debug.contains("claude-haiku-5-5"));
}

/// Polls for up to 2 s until the process the fake wrote in `pid` is gone.
async fn gone(home: &Path) -> bool {
    for _ in 0..40 {
        if !alive(home) {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    false
}

#[tokio::test]
async fn runs_in_home() {
    let dir = home(Some(CLASSIFICATION), &[]);
    classify(config(dir.path())).await.unwrap();
    let expected = dir.path().canonicalize().unwrap();
    assert_eq!(
        read(dir.path(), "pwd").trim_end(),
        expected.to_str().unwrap()
    );
}

#[tokio::test]
async fn result_read_before_a_late_timeout_counts() {
    let dir = home(Some(CLASSIFICATION), &[("close_stdout", ""), ("sleep", "")]);
    let mut config = config(dir.path());
    config.timeout = Duration::from_millis(300);
    let result = classify(config).await;
    assert!(
        matches!(result, Ok(ClassifierOutcome::Classified { .. })),
        "{result:?}"
    );
    assert!(!alive(dir.path()));
}

#[tokio::test]
async fn dropped_call_kills_the_child() {
    let dir = home(None, &[("sleep", "")]);
    let outer =
        tokio::time::timeout(Duration::from_millis(300), classify(config(dir.path()))).await;
    assert!(outer.is_err(), "the call should still be running");
    assert!(gone(dir.path()).await);
}

#[tokio::test]
async fn child_that_never_reads_stdin_does_not_block() {
    let dir = home(None, &[("noread", "")]);
    let mut config = config(dir.path());
    config.timeout = Duration::from_millis(300);
    config.max_body_chars = MaxBodyChars::MAX;
    let mut request = request();
    // 4-byte characters: the rendered body is well past a 64 KiB pipe
    // buffer even once cut to `MaxBodyChars::MAX` characters.
    request.mail.body = "\u{1D538}".repeat(50_000);
    assert_eq!(request.mail.body.len(), 200_000);
    let started = Instant::now();
    let result = classifier(config).classify(&request).await;
    assert!(started.elapsed() < Duration::from_secs(5));
    assert_eq!(unavailable_detail(result), "claude_code_timeout");
    assert!(!alive(dir.path()));
}

fn window(kind: UsageWindowKind, utilization: f64, resets_at: i64) -> UsageWindow {
    UsageWindow {
        kind,
        utilization,
        resets_at: DateTime::from_timestamp(resets_at, 0).unwrap(),
    }
}

/// The next run's stream, in place of the one before.
fn stream(dir: &TempDir, stream: &str) {
    std::fs::write(dir.path().join("stream.jsonl"), stream).unwrap();
}

#[tokio::test]
async fn usage_is_what_the_last_run_that_told_it_said() {
    let dir = home(Some(CLASSIFICATION), &[]);
    let classifier = classifier(config(dir.path()));
    // This stream tells nothing.
    classifier.classify(&request()).await.unwrap();
    assert_eq!(classifier.subscription_usage(), None);

    stream(
        &dir,
        include_str!("fixtures/cli_2_1_334_classification.jsonl"),
    );
    classifier.classify(&request()).await.unwrap();
    assert_eq!(
        classifier.subscription_usage(),
        Some(SubscriptionUsage {
            observed_at: now(),
            windows: vec![
                window(UsageWindowKind::FiveHour, 0.13, 1_796_730_600),
                window(UsageWindowKind::SevenDay, 0.71, 1_796_936_400),
            ],
        })
    );

    // Only names the five hours: the week is no longer known at that time.
    stream(
        &dir,
        include_str!("fixtures/warning_then_classification.jsonl"),
    );
    classifier.classify(&request()).await.unwrap();
    let expected = [window(UsageWindowKind::FiveHour, 0.9, 1_796_482_800)];
    assert_eq!(classifier.subscription_usage().unwrap().windows, expected);

    // A run that tells nothing forgets nothing.
    stream(&dir, CLASSIFICATION);
    classifier.classify(&request()).await.unwrap();
    assert_eq!(classifier.subscription_usage().unwrap().windows, expected);
}

#[tokio::test]
async fn usage_is_read_from_a_run_the_limit_stopped() {
    let dir = home(
        Some(concat!(
            r#"{"type":"system","subtype":"init","apiKeySource":"none"}"#,
            "\n",
            r#"{"type":"rate_limit_event","rate_limit_info":{"status":"rejected","rateLimitType":"five_hour","resetsAt":1796730600,"unifiedWindows":{"five_hour":{"utilization":1.02,"resetsAt":1796730600}}}}"#,
            "\n",
        )),
        &[],
    );
    let classifier = classifier(config(dir.path()));
    assert!(classifier.classify(&request()).await.is_err());
    assert_eq!(
        classifier.subscription_usage().unwrap().windows,
        [window(UsageWindowKind::FiveHour, 1.02, 1_796_730_600)]
    );
}

#[tokio::test]
async fn usage_has_the_time_of_its_run_and_its_shortest_period_first() {
    let told = concat!(
        r#"{"type":"rate_limit_event","rate_limit_info":{"rateLimitType":"seven_day","utilization":0.5,"resetsAt":200}}"#,
        "\n",
        r#"{"type":"rate_limit_event","rate_limit_info":{"rateLimitType":"five_hour","utilization":0.1,"resetsAt":100}}"#,
        "\n",
    );
    let dir = home(Some(&format!("{told}{CLASSIFICATION}")), &[]);
    let clock = Arc::new(FixedClock::new(now()));
    let classifier = ClaudeCodeClassifier::new(config(dir.path()), clock.clone());
    let hour = chrono::TimeDelta::hours(1);
    for _ in 0..2 {
        clock.advance(hour);
        classifier.classify(&request()).await.unwrap();
    }
    let usage = classifier.subscription_usage().unwrap();
    assert_eq!(usage.observed_at, now() + hour * 2);
    assert_eq!(
        usage.windows,
        [
            window(UsageWindowKind::FiveHour, 0.1, 100),
            window(UsageWindowKind::SevenDay, 0.5, 200),
        ]
    );

    // A run that tells nothing changes nothing, its date included.
    stream(&dir, CLASSIFICATION);
    clock.advance(hour);
    classifier.classify(&request()).await.unwrap();
    assert_eq!(classifier.subscription_usage(), Some(usage));
}

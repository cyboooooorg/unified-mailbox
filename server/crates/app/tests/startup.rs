//! Runs the server binary to check what an operator sees when startup
//! fails: the reason on stderr and exit status 1, whatever `RUST_LOG`.

use std::fs;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

fn run(dir: &std::path::Path, vars: &[(&str, &str)]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_unified-mailbox"))
        .current_dir(dir)
        .env_clear()
        .envs(vars.iter().copied())
        .output()
        .expect("run the server")
}

#[test]
fn invalid_variables_listed() {
    let dir = tempfile::tempdir().unwrap();
    let out = run(
        dir.path(),
        &[("DRY_RUN", "maybe"), ("SPAM_THRESHOLD", "101")],
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1));
    assert!(stderr.contains("DRY_RUN"), "{stderr}");
    assert!(stderr.contains("SPAM_THRESHOLD"), "{stderr}");
}

#[test]
fn unreadable_dotenv_stops_the_server() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join(".env")).unwrap();
    let out = run(dir.path(), &[("DATA_DIR", "./d")]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1));
    assert!(stderr.starts_with(".env: cannot read:"), "{stderr}");
    assert!(!dir.path().join("d").exists(), "started anyway");
}

#[test]
fn dotenv_not_utf8_stops_the_server_without_its_content() {
    let dir = tempfile::tempdir().unwrap();
    let mut content = b"DRY_RUN=true\nSOME_TOKEN=invented-0000".to_vec();
    content.push(0xff);
    content.push(b'\n');
    fs::write(dir.path().join(".env"), content).unwrap();
    let out = run(dir.path(), &[("DATA_DIR", "./d")]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1));
    assert!(stderr.starts_with(".env: cannot read:"), "{stderr}");
    assert!(!stderr.contains("invented-0000"), "{stderr}");
}

#[cfg(unix)]
#[test]
fn known_variable_not_utf8_is_reported_without_its_value() {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;

    let dir = tempfile::tempdir().unwrap();
    let mut value = b"./invented-0000".to_vec();
    value.push(0xff);
    let out = Command::new(env!("CARGO_BIN_EXE_unified-mailbox"))
        .current_dir(dir.path())
        .env_clear()
        .env("DATA_DIR", OsString::from_vec(value))
        .output()
        .expect("run the server");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1));
    assert!(
        stderr.contains("DATA_DIR: value is not valid UTF-8"),
        "{stderr}"
    );
    assert!(!stderr.contains("invented-0000"), "{stderr}");
    assert!(
        !dir.path().join("data").exists(),
        "fell back to the default"
    );
}

#[test]
fn fatal_error_shown_when_logs_filter_it_out() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("afile"), "").unwrap();
    let out = run(
        dir.path(),
        &[("DATA_DIR", "./afile"), ("RUST_LOG", "sqlite=debug")],
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1));
    assert!(stderr.contains("DATA_DIR"), "{stderr}");
}

const BIN: &str = env!("CARGO_BIN_EXE_unified-mailbox");

/// Lets the system choose the port when the server binds it. A port chosen
/// here and released for the server could be taken by another test meanwhile.
const ANY_PORT: &str = "127.0.0.1:0";

/// Raw HTTP/1.1 over a TCP stream: `(status, body)`.
fn request(
    addr: SocketAddr,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: &str,
) -> std::io::Result<(u16, String)> {
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(2))?;
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    let mut head = format!("{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n");
    for (name, value) in headers {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    head.push_str(&format!("Content-Length: {}\r\n\r\n{body}", body.len()));
    stream.write_all(head.as_bytes())?;
    let mut raw = String::new();
    stream.read_to_string(&mut raw)?;
    let status = raw
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| std::io::Error::other(format!("bad response: {raw:?}")))?;
    let body = raw.split_once("\r\n\r\n").map(|(_, b)| b).unwrap_or("");
    Ok((status, body.to_owned()))
}

/// A running server, killed when dropped so a failing test leaves none.
struct Server {
    child: Child,
    addr: SocketAddr,
    log: PathBuf,
}

impl Server {
    fn start(dir: &Path) -> Server {
        Server::start_with(dir, &[])
    }

    /// Spawns the server without waiting for it: `addr` is not known yet.
    fn spawn(dir: &Path, vars: &[(&str, &str)]) -> Server {
        let log = dir.join("stderr.log");
        let child = Command::new(BIN)
            .current_dir(dir)
            .env_clear()
            .env("DATA_DIR", "./d")
            .env("LISTEN_ADDR", ANY_PORT)
            .env("RUST_LOG", "warn,unified_mailbox=info")
            .env("NO_COLOR", "1")
            .envs(vars.iter().copied())
            .stdout(Stdio::null())
            .stderr(fs::File::create(&log).unwrap())
            .spawn()
            .expect("spawn the server");
        let addr = ANY_PORT.parse().unwrap();
        Server { child, addr, log }
    }

    /// Starts the server with extra environment variables, then waits until
    /// it answers on the address it logged: a `RUST_LOG` in `vars` must keep
    /// that record.
    fn start_with(dir: &Path, vars: &[(&str, &str)]) -> Server {
        let mut server = Server::spawn(dir, vars);
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(addr) = server.logged_addr() {
                server.addr = addr;
                if let Ok((200, _)) = request(addr, "GET", "/api/v1/health", &[], "") {
                    return server;
                }
            }
            if let Some(status) = server.child.try_wait().unwrap() {
                panic!("the server exited early: {status}\n{}", server.logged());
            }
            assert!(
                Instant::now() < deadline,
                "the server did not answer in 10 s\n{}",
                server.logged()
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// What the server wrote on stderr so far.
    fn logged(&self) -> String {
        fs::read_to_string(&self.log).unwrap()
    }

    /// The address of the "listening" record, once its line is complete.
    fn logged_addr(&self) -> Option<SocketAddr> {
        let logged = self.logged();
        let (_, rest) = logged.split_once("listening addr=")?;
        let (addr, _) = rest.split_once('\n')?;
        Some(addr.parse().expect(addr))
    }

    /// Sends `signal`, then expects a clean exit.
    fn stops_cleanly(&mut self, signal: &str) {
        let status = self.stop(signal);
        assert!(status.success(), "SIG{signal}: {status}\n{}", self.logged());
    }

    /// Sends `signal` (`TERM`, `INT`), then waits up to 10 s for the exit
    /// status.
    fn stop(&mut self, signal: &str) -> std::process::ExitStatus {
        let status = Command::new("kill")
            .args([&format!("-{signal}"), &self.child.id().to_string()])
            .status()
            .expect("run kill");
        assert!(status.success());
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                return status;
            }
            assert!(
                Instant::now() < deadline,
                "no exit within 10 s of SIG{signal}"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn pair_code(dir: &Path) -> Output {
    Command::new(BIN)
        .arg("pair-code")
        .current_dir(dir)
        .env_clear()
        .env("DATA_DIR", "./d")
        .env("RUST_LOG", "off")
        .output()
        .expect("run pair-code")
}

#[test]
fn serves_until_sigterm() {
    let dir = tempfile::tempdir().unwrap();
    let mut server = Server::start(dir.path());
    assert!(dir.path().join("d/unified-mailbox.db").is_file());
    assert!(dir.path().join("d/secret.key").is_file());
    server.stops_cleanly("TERM");
}

#[test]
fn serves_without_an_anthropic_key_and_warns() {
    let dir = tempfile::tempdir().unwrap();
    let mut server = Server::start(dir.path());
    let (status, _) = request(server.addr, "GET", "/api/v1/health", &[], "").unwrap();
    assert_eq!(status, 200);
    server.stops_cleanly("TERM");
    let logged = server.logged();
    assert!(
        logged.contains("ANTHROPIC_API_KEY is not set: the classifier is unavailable"),
        "{logged}"
    );
}

#[test]
fn serves_with_claude_code_without_a_token_and_warns() {
    let dir = tempfile::tempdir().unwrap();
    let mut server = Server::start_with(dir.path(), &[("CLASSIFIER_BACKEND", "claude-code")]);
    let (status, _) = request(server.addr, "GET", "/api/v1/health", &[], "").unwrap();
    assert_eq!(status, 200);
    server.stops_cleanly("TERM");
    let logged = server.logged();
    assert!(
        logged.contains("CLAUDE_CODE_OAUTH_TOKEN is not set: the classifier is unavailable"),
        "{logged}"
    );
    assert!(dir.path().join("d/claude-code").is_dir());
}

#[test]
fn claude_code_with_a_token_logs_no_missing_credential_warning() {
    let dir = tempfile::tempdir().unwrap();
    let mut server = Server::start_with(
        dir.path(),
        &[
            ("CLASSIFIER_BACKEND", "claude-code"),
            ("CLAUDE_CODE_OAUTH_TOKEN", "test-token-not-real"),
        ],
    );
    let (status, _) = request(server.addr, "GET", "/api/v1/health", &[], "").unwrap();
    assert_eq!(status, 200);
    server.stops_cleanly("TERM");
    let logged = server.logged();
    assert!(!logged.contains("ANTHROPIC_API_KEY"), "{logged}");
    assert!(!logged.contains("CLAUDE_CODE_OAUTH_TOKEN"), "{logged}");
}

#[test]
fn serves_until_sigint() {
    let dir = tempfile::tempdir().unwrap();
    let mut server = Server::start(dir.path());
    server.stops_cleanly("INT");
}

/// The signal is sent as soon as the record is there, without waiting for an
/// answer: the server must already handle it.
#[test]
fn a_signal_right_after_listening_stops_cleanly() {
    for signal in ["INT", "TERM"] {
        let dir = tempfile::tempdir().unwrap();
        let mut server = Server::spawn(dir.path(), &[]);
        let deadline = Instant::now() + Duration::from_secs(10);
        while server.logged_addr().is_none() {
            assert!(Instant::now() < deadline, "{}", server.logged());
            std::thread::sleep(Duration::from_millis(1));
        }
        server.stops_cleanly(signal);
        assert!(server.logged().contains("stopped"), "{}", server.logged());
    }
}

#[test]
fn logs_go_to_stderr_not_stdout() {
    let dir = tempfile::tempdir().unwrap();
    let out = Command::new(BIN)
        .arg("pair-code")
        .current_dir(dir.path())
        .env_clear()
        .env("DATA_DIR", "./d")
        .env("RUST_LOG", "info")
        .output()
        .expect("run pair-code");
    assert!(out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.starts_with("Pairing code: "), "{stdout}");
    assert_eq!(stdout.lines().count(), 2, "{stdout}");
    assert!(
        !String::from_utf8_lossy(&out.stderr).is_empty(),
        "expected logs on stderr at RUST_LOG=info"
    );
}

#[test]
fn pair_code_while_serving() {
    let dir = tempfile::tempdir().unwrap();
    let mut server = Server::start(dir.path());
    let out = pair_code(dir.path());
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let line = stdout.lines().next().unwrap();
    let code = line.strip_prefix("Pairing code: ").expect(line);
    let bytes = code.as_bytes();
    assert_eq!(bytes.len(), 9, "{code}");
    assert_eq!(bytes[4], b'-', "{code}");
    assert!(
        code.bytes()
            .enumerate()
            .all(|(i, b)| i == 4 || b.is_ascii_digit() || b.is_ascii_uppercase()),
        "{code}"
    );
    assert!(stdout.contains("Valid until "), "{stdout}");

    let body = format!(r#"{{"code":"{code}","name":"test phone"}}"#);
    let (status, response) = request(
        server.addr,
        "POST",
        "/api/v1/pairing",
        &[("Content-Type", "application/json")],
        &body,
    )
    .unwrap_or_else(|err| panic!("pairing failed: {err}\n{}", server.logged()));
    assert_eq!(status, 201, "{response}\n{}", server.logged());
    server.stops_cleanly("TERM");
}

#[test]
fn pair_code_on_fresh_install() {
    let dir = tempfile::tempdir().unwrap();
    let out = pair_code(dir.path());
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(dir.path().join("d/unified-mailbox.db").is_file());
    assert!(dir.path().join("d/secret.key").is_file());
}

#[test]
fn port_in_use() {
    let dir = tempfile::tempdir().unwrap();
    let held = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = held.local_addr().unwrap();
    let out = run(
        dir.path(),
        &[
            ("DATA_DIR", "./d"),
            ("LISTEN_ADDR", &addr.to_string()),
            ("RUST_LOG", "off"),
        ],
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1));
    assert!(stderr.contains("LISTEN_ADDR"), "{stderr}");
}

#[test]
fn unknown_argument() {
    let dir = tempfile::tempdir().unwrap();
    let out = Command::new(BIN)
        .arg("serve")
        .current_dir(dir.path())
        .env_clear()
        .env("DATA_DIR", "./d")
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(2));
    assert!(stderr.contains("usage:"), "{stderr}");
    assert!(!dir.path().join("d").exists());
}

/// Pairs a device through the running server and returns its bearer token.
fn pair_device(server: &Server, dir: &Path) -> String {
    let out = pair_code(dir);
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    let code = stdout
        .lines()
        .next()
        .and_then(|line| line.strip_prefix("Pairing code: "))
        .unwrap_or_else(|| panic!("no pairing code: {out:?}\n{}", server.logged()))
        .to_owned();
    let body = format!(r#"{{"code":"{code}","name":"test phone"}}"#);
    let (status, response) = request(
        server.addr,
        "POST",
        "/api/v1/pairing",
        &[("Content-Type", "application/json")],
        &body,
    )
    .unwrap_or_else(|err| panic!("pairing failed: {err}\n{}", server.logged()));
    assert_eq!(status, 201, "{response}\n{}", server.logged());
    let (_, rest) = response.split_once("\"token\":\"").expect(&response);
    rest.split('"').next().unwrap().to_owned()
}

#[test]
fn sigint_with_open_event_stream() {
    let dir = tempfile::tempdir().unwrap();
    let mut server = Server::start(dir.path());
    let token = pair_device(&server, dir.path());

    let mut stream = TcpStream::connect_timeout(&server.addr, Duration::from_secs(2)).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let head = format!(
        "GET /api/v1/events HTTP/1.1\r\nHost: {}\r\nAuthorization: Bearer {token}\r\n\r\n",
        server.addr
    );
    stream.write_all(head.as_bytes()).unwrap();
    let mut received = String::new();
    let mut buf = [0u8; 1024];
    while !received.contains("retry: 3000") {
        let n = stream.read(&mut buf).expect("read the event stream");
        assert!(n > 0, "the stream ended early: {received:?}");
        received.push_str(&String::from_utf8_lossy(&buf[..n]));
    }

    // The stream is still open: the shutdown must end it.
    server.stops_cleanly("INT");
}

/// Runs `work` on the store of `dir`, opened the way the binary opens it.
fn with_store<T>(dir: &Path, work: impl AsyncFnOnce(&sqlite::Store) -> T) -> T {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let store = sqlite::Store::open(sqlite::StoreConfig {
            database: dir.join("d/unified-mailbox.db"),
            key_file: dir.join("d/secret.key"),
        })
        .await
        .unwrap();
        let out = work(&store).await;
        store.close().await;
        out
    })
}

/// Creates the store the way the binary does, then a running job in it.
fn running_job(dir: &Path) -> domain::JobId {
    use ports::{JobRepository, NewJob};

    assert!(pair_code(dir).status.success());
    with_store(dir, async |store| {
        store
            .create(NewJob {
                kind: domain::JobKind::new("labels_sync").unwrap(),
                total: Some(10),
                created_at: chrono::Utc::now(),
            })
            .await
            .unwrap()
            .id
    })
}

#[test]
fn running_job_interrupted_after_restart() {
    let dir = tempfile::tempdir().unwrap();
    let id = running_job(dir.path());

    let mut server = Server::start(dir.path());
    let token = pair_device(&server, dir.path());
    let auth = format!("Bearer {token}");
    let (status, body) = request(
        server.addr,
        "GET",
        &format!("/api/v1/jobs/{}", id.get()),
        &[("Authorization", &auth)],
        "",
    )
    .unwrap();
    assert_eq!(status, 200, "{body}");
    assert!(body.contains(r#""status":"interrupted""#), "{body}");
    assert!(!body.contains(r#""finished_at":null"#), "{body}");
    server.stops_cleanly("TERM");
}

#[test]
fn failed_bind_leaves_running_jobs_alone() {
    use ports::JobRepository;

    // A second server started by mistake on the data directory of a live
    // one must not mark the live server's jobs interrupted.
    let dir = tempfile::tempdir().unwrap();
    let id = running_job(dir.path());
    let held = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = held.local_addr().unwrap();
    let out = run(
        dir.path(),
        &[
            ("DATA_DIR", "./d"),
            ("LISTEN_ADDR", &addr.to_string()),
            ("RUST_LOG", "off"),
        ],
    );
    assert_eq!(out.status.code(), Some(1));
    let job = with_store(dir.path(), async |store| {
        store.get(id).await.unwrap().expect("the job")
    });
    assert_eq!(job.status, domain::JobStatus::Running);
}

#[test]
fn tags_are_seeded_on_first_start() {
    let dir = tempfile::tempdir().unwrap();
    let server = Server::start(dir.path());
    let token = pair_device(&server, dir.path());
    let (status, body) = request(
        server.addr,
        "GET",
        "/api/v1/tags",
        &[("Authorization", &format!("Bearer {token}"))],
        "",
    )
    .unwrap();
    assert_eq!(status, 200, "{body}");
    let keys: Vec<&str> = body
        .split("\"key\":\"")
        .skip(1)
        .map(|rest| rest.split('"').next().unwrap())
        .collect();
    assert_eq!(keys.len(), 8, "{body}");
    assert_eq!(keys[0], "important");
    assert_eq!(keys[7], "spam");
}

#[test]
fn archive_categories_protect_their_tags_from_deletion() {
    let dir = tempfile::tempdir().unwrap();
    let server = Server::start_with(dir.path(), &[("ARCHIVE_CATEGORIES", "newsletter")]);
    let token = pair_device(&server, dir.path());
    let (status, body) = request(
        server.addr,
        "DELETE",
        "/api/v1/tags/newsletter",
        &[("Authorization", &format!("Bearer {token}"))],
        "",
    )
    .unwrap();
    assert_eq!(status, 409, "{body}");
    assert!(body.contains("tag_in_use"), "{body}");
}

#[test]
fn archive_category_naming_no_tag_fails_startup() {
    let dir = tempfile::tempdir().unwrap();
    let out = run(
        dir.path(),
        &[
            ("ARCHIVE_CATEGORIES", "invoices"),
            ("LISTEN_ADDR", ANY_PORT),
        ],
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "{stderr}");
    assert!(stderr.contains("ARCHIVE_CATEGORIES"), "{stderr}");
    assert!(stderr.contains("invoices"), "{stderr}");
}

#[test]
fn trusted_senders_public_domain_fails_startup() {
    let dir = tempfile::tempdir().unwrap();
    let out = run(dir.path(), &[("TRUSTED_SENDERS", "gmail.com")]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "{stderr}");
    assert!(stderr.contains("TRUSTED_SENDERS"), "{stderr}");
    assert!(stderr.contains("gmail.com"), "{stderr}");
}

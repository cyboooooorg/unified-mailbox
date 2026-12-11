//! Runs the CLI once: builds the command, feeds stdin, reads stdout into a
//! [`Run`], and leaves no process behind on any path out.

use std::process::Stdio;

use classifier_prompt::{output_schema, system_prompt};
use domain::{Language, Tag};
use ports::{ClassifierError, Secret};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdout, Command};
use tokio::task::AbortHandle;

use crate::ClaudeCodeConfig;
use crate::stream::{Run, Step};

fn unavailable(detail: &str) -> ClassifierError {
    ClassifierError::Unavailable {
        detail: detail.into(),
        retry_at: None,
        permanent: false,
    }
}

/// The CLI command: cleared environment, `home` as home and working
/// directory, no tools, settings, MCP servers, commands or session.
///
/// Arguments hold tag keys, names and descriptions only: the mail goes
/// through stdin, since arguments are readable in `/proc`.
pub(crate) fn command(
    config: &ClaudeCodeConfig,
    token: &Secret,
    tags: &[Tag],
    language: Language,
) -> Command {
    let mut command = Command::new(&config.program);
    command.env_clear();
    if let Some(path) = &config.search_path {
        command.env("PATH", path);
    }
    command
        .env("HOME", &config.home)
        .env("CLAUDE_CODE_OAUTH_TOKEN", token.expose())
        .env("DISABLE_AUTOUPDATER", "1")
        .env("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1")
        .current_dir(&config.home)
        .kill_on_drop(true)
        .args(["-p", "--output-format", "stream-json", "--verbose"])
        .args(["--input-format", "text"])
        .args(["--model", config.model.as_str()])
        .args(["--effort", config.effort.as_str()])
        .arg("--system-prompt")
        .arg(system_prompt(tags, language))
        .arg("--json-schema")
        .arg(output_schema(tags).to_string())
        .args([
            "--tools",
            "",
            "--setting-sources",
            "",
            "--strict-mcp-config",
        ])
        .args(["--disable-slash-commands", "--no-session-persistence"])
        .args(["--max-turns", "4"]);
    command
}

/// Aborts the stdin writer when the call ends, however it ends.
struct AbortOnDrop(AbortHandle);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Spawns `command`, writes `input` to its stdin and reads its stdout
/// until EOF or [`Step::Stop`], within `timeout`.
///
/// The child is killed on `Stop` and on timeout, and by `kill_on_drop`
/// when the future is dropped. A timeout after the `result` line was read
/// (stdout closed, the child slow to exit) keeps the run as read; before
/// it, the call is `claude_code_timeout`. The exit status is waited for
/// but not read: the stream alone decides the outcome.
pub(crate) async fn run(
    mut command: Command,
    input: String,
    timeout: std::time::Duration,
) -> Result<Run, ClassifierError> {
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| {
            tracing::warn!(kind = %error.kind(), "cannot start the claude code cli");
            unavailable("claude_code_spawn")
        })?;
    let (Some(mut stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
        let _ = child.kill().await;
        return Err(unavailable("claude_code_spawn"));
    };

    // Never awaited: a child that stops reading stdin would block the
    // call. A killed child makes the write fail (`EPIPE`), ignored.
    let writer = tokio::spawn(async move {
        let _ = stdin.write_all(input.as_bytes()).await;
        let _ = stdin.shutdown().await;
    });
    let _writer = AbortOnDrop(writer.abort_handle());

    // Outside the timed future, so that what was read before a timeout
    // is kept: a `result` already read still counts.
    let mut run = Run::default();
    let finished = tokio::time::timeout(timeout, read(&mut child, stdout, &mut run))
        .await
        .is_ok();
    if !finished {
        let _ = child.kill().await;
        if run.result.is_none() {
            return Err(unavailable("claude_code_timeout"));
        }
    }
    Ok(run)
}

async fn read(child: &mut Child, stdout: ChildStdout, run: &mut Run) {
    let mut reader = BufReader::new(stdout);
    let mut line = Vec::new();
    loop {
        line.clear();
        match reader.read_until(b'\n', &mut line).await {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        if run.push(&String::from_utf8_lossy(&line)) == Step::Stop {
            let _ = child.kill().await;
            return;
        }
    }
    let _ = child.wait().await;
}

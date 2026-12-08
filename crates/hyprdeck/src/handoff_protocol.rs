//! Bounded, same-user stream for a single locally green-lit window.
//! No verb opens another window, changes scope, or simulates a local decision.
use std::io::{self, BufRead, Read, Write};
use std::os::fd::AsRawFd;
use std::path::Path;
use std::process::Stdio;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant};

use hyprdeck_core::{
    handoff::{HandoffAuthority, HandoffId, HandoffMode, HandoffView},
    handoff_grant::CurrentWindow,
};
use serde::Deserialize;
use tokio::{
    io::{AsyncBufRead, AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::UnixStream,
    process::Command,
    sync::mpsc,
    task::JoinHandle,
    time::timeout,
};

const COMMAND_LIMIT: usize = 8192;
const RECEIPT_LIMIT: usize = 16384;
const STEP: Duration = Duration::from_secs(3);
pub(crate) const LEASE: Duration = Duration::from_secs(120);

#[derive(Clone, Copy, clap::ValueEnum, PartialEq, Eq)]
pub(crate) enum Scope {
    Inspect,
    Activate,
    Edit,
}

impl Scope {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Inspect => "inspect",
            Self::Activate => "activate",
            Self::Edit => "edit",
        }
    }

    pub(crate) fn permission(self) -> &'static str {
        match self {
            Self::Inspect => "Inspect labelled controls",
            Self::Activate => "Inspect and activate controls",
            Self::Edit => "Inspect, activate and edit text",
        }
    }

    pub(crate) fn parse(value: &str) -> Option<Self> {
        match value {
            "inspect" => Some(Self::Inspect),
            "activate" => Some(Self::Activate),
            "edit" => Some(Self::Edit),
            _ => None,
        }
    }

    fn allows(self, op: Operation) -> bool {
        match op {
            Operation::Inspect => true,
            Operation::Activate => self != Self::Inspect,
            Operation::ReplaceText => self == Self::Edit,
        }
    }
}

pub(crate) struct RequestConnection {
    pub(crate) scope: Scope,
    pub(crate) stream: UnixStream,
}

impl RequestConnection {
    // Before consent even the ability to queue an app request is absent.
    // EOF or unsolicited command data closes the unapproved connection.
    pub(crate) fn still_waiting(&self) -> bool {
        let mut single = [0_u8];
        // Tokio's readiness cache can report WouldBlock until the next poll
        // even when the peer has already written. Check the kernel queue
        // immediately without consuming any byte or relying on readiness.
        use nix::{
            errno::Errno,
            sys::socket::{MsgFlags, recv},
        };
        matches!(
            recv(
                self.stream.as_raw_fd(),
                &mut single,
                MsgFlags::MSG_PEEK | MsgFlags::MSG_DONTWAIT,
            ),
            Err(Errno::EAGAIN),
        )
    }
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Operation {
    Inspect,
    Activate,
    ReplaceText,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    id: u64,
    op: Operation,
    handle: Option<String>,
    text: Option<String>,
}

impl Request {
    fn permit(&self, scope: Scope, previous: u64) -> bool {
        let handle = self.handle.as_deref().is_some_and(|h| {
            !h.is_empty()
                && h.len() <= 96
                && h.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b':' | b'-' | b'_'))
        });
        self.id > previous
            && scope.allows(self.op)
            && match self.op {
                Operation::Inspect => self.handle.is_none() && self.text.is_none(),
                Operation::Activate => handle && self.text.is_none(),
                Operation::ReplaceText => {
                    handle
                        && self.text.as_ref().is_some_and(|text| {
                            text.len() <= 1024
                                && text
                                    .chars()
                                    .all(|c| !c.is_control() || matches!(c, '\t' | '\n'))
                        })
                }
            }
    }
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

async fn limited_line<R: AsyncBufRead + Unpin>(
    reader: &mut R,
    limit: usize,
) -> io::Result<Option<Vec<u8>>> {
    let mut line = Vec::new();
    loop {
        let buffer = reader.fill_buf().await?;
        if buffer.is_empty() {
            return if line.is_empty() {
                Ok(None)
            } else {
                Err(invalid("incomplete handoff line"))
            };
        }
        let end = buffer.iter().position(|b| *b == b'\n');
        let take = end.map_or(buffer.len(), |position| position + 1);
        if line.len() + take > limit {
            return Err(invalid("handoff line too large"));
        }
        line.extend_from_slice(&buffer[..take]);
        reader.consume(take);
        if end.is_some() {
            return Ok(Some(line));
        }
    }
}

/// The CLI does not send stdin until the panel and the local user have opened
/// this same connection. Retaining the connected stream is the capability.
pub(crate) async fn run_cli(mut stream: UnixStream) -> io::Result<()> {
    let (read, mut write) = stream.split();
    let mut output = BufReader::new(read);
    eprintln!("Waiting for an Allow click on the focused window in HyprDeck.");
    let hello = timeout(
        Duration::from_secs(24),
        limited_line(&mut output, RECEIPT_LIMIT),
    )
    .await
    .map_err(io::Error::other)??
    .ok_or(invalid("HyprDeck did not authorize this window request"))?;
    if serde_json::from_slice::<serde_json::Value>(&hello)
        .ok()
        .and_then(|v| v.get("state").and_then(|v| v.as_str()).map(str::to_owned))
        .as_deref()
        != Some("authorized")
    {
        return Err(invalid("HyprDeck did not authorize this window request"));
    }
    let print = |line: &[u8]| {
        let mut stdout = io::stdout().lock();
        stdout.write_all(line)?;
        stdout.flush()
    };
    print(&hello)?;
    // A std reader on a dedicated thread does not enter Tokio's blocking
    // pool; a session can exit even when terminal stdin is idle.
    let (send, mut receive) = mpsc::channel::<Vec<u8>>(1);
    std::thread::spawn(move || {
        let mut stdin = io::stdin().lock();
        loop {
            let mut line = Vec::new();
            if stdin
                .by_ref()
                .take(COMMAND_LIMIT as u64 + 1)
                .read_until(b'\n', &mut line)
                .ok()
                .is_none_or(|len| len == 0 || len > COMMAND_LIMIT)
                || line.last() != Some(&b'\n')
                || send.blocking_send(line).is_err()
            {
                break;
            }
        }
    });
    // Select only between whole pipe lifetimes. This preserves partial reads
    // and lets local Stop exit even if the CLI is currently waiting on stdin.
    let receive_output = async {
        while let Some(line) = limited_line(&mut output, RECEIPT_LIMIT).await? {
            print(&line)?;
        }
        Ok::<_, io::Error>(())
    };
    let send_input = async {
        while let Some(line) = receive.recv().await {
            write.write_all(&line).await?;
        }
        write.shutdown().await
    };
    tokio::pin!(receive_output, send_input);
    tokio::select! {
        result = &mut receive_output => result,
        result = &mut send_input => {
            result?;
            receive_output.await
        }
    }
}

/// Same authority model as the named adapter pilot, but with a versionable
/// typed protocol. Stop revokes authority independently of both subprocesses.
pub(crate) struct SemanticSession {
    authority: HandoffAuthority,
    id: HandoffId,
    waiting: Option<(RequestConnection, Command)>,
    task: Option<JoinHandle<io::Result<()>>>,
    valid: Arc<AtomicBool>,
}

impl SemanticSession {
    pub(crate) fn new(
        window: &CurrentWindow,
        conn: RequestConnection,
        command: Command,
        now: Instant,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        if !conn.still_waiting() {
            return Err("requester disconnected or sent unapproved data".into());
        }
        let mut authority = HandoffAuthority::default();
        let id = authority.start(
            window.target().clone(),
            "Local helper".into(),
            LEASE,
            now,
            window.observation(),
        )?;
        Ok(Self {
            authority,
            id,
            waiting: Some((conn, command)),
            task: None,
            valid: Arc::new(AtomicBool::new(true)),
        })
    }

    pub(crate) fn reconcile(
        &mut self,
        now: Instant,
        current: &CurrentWindow,
        indicators_ready: bool,
    ) -> io::Result<()> {
        self.authority
            .check_dispatch(self.id, now, current.observation())
            .map_err(io::Error::other)?;
        if indicators_ready && let Some((request, command)) = self.waiting.take() {
            if !request.still_waiting() {
                return Err(invalid("requester disconnected or sent unapproved data"));
            }
            let app = current.app_id.clone();
            let valid = self.valid.clone();
            self.task = Some(tokio::spawn(run_session(request, command, app, valid)));
        }
        Ok(())
    }

    pub(crate) fn view(&mut self, now: Instant) -> Option<HandoffView<'_>> {
        if self.task.as_ref().is_some_and(|task| task.is_finished()) {
            return None;
        }
        self.authority
            .view(now)
            .filter(|view| view.mode == HandoffMode::Driving)
    }

    pub(crate) fn stop(&mut self) {
        self.authority.stop(self.id);
        self.valid.store(false, Ordering::Release);
        self.waiting.take();
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

impl Drop for SemanticSession {
    fn drop(&mut self) {
        self.stop();
    }
}

async fn run_session(
    request: RequestConnection,
    mut adapter: Command,
    app: String,
    valid: Arc<AtomicBool>,
) -> io::Result<()> {
    let scope = request.scope;
    let (read, mut write) = request.stream.into_split();
    let mut peer = BufReader::new(read);
    let mut child = adapter
        .kill_on_drop(true)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let mut input = child.stdin.take().ok_or(invalid("missing adapter pipe"))?;
    let mut output = BufReader::new(child.stdout.take().ok_or(invalid("missing adapter pipe"))?);
    let hello = format!(
        "{{\"state\":\"authorized\",\"version\":1,\"app\":{},\"scope\":\"{}\"}}\n",
        serde_json::to_string(&app).map_err(io::Error::other)?,
        scope.as_str()
    );
    timeout(STEP, write.write_all(hello.as_bytes()))
        .await
        .map_err(io::Error::other)??;
    let mut previous = 0;
    loop {
        let next = tokio::select! {
            next = limited_line(&mut peer, COMMAND_LIMIT) => next?,
            _ = child.wait() => return Err(invalid("window adapter exited")),
        };
        let Some(line) = next else { break };
        let message: Request = serde_json::from_slice(&line).map_err(io::Error::other)?;
        if !message.permit(scope, previous) || !valid.load(Ordering::Acquire) {
            return Err(invalid("handoff request exceeds the local grant"));
        }
        previous = message.id;
        timeout(STEP, input.write_all(&line))
            .await
            .map_err(io::Error::other)??;
        let receipt = timeout(STEP, limited_line(&mut output, RECEIPT_LIMIT))
            .await
            .map_err(io::Error::other)??
            .ok_or(invalid("adapter ended; action not retried"))?;
        let header: Receipt = serde_json::from_slice(&receipt).map_err(io::Error::other)?;
        if header.id != message.id || !valid.load(Ordering::Acquire) {
            return Err(invalid("receipt does not belong to the active request"));
        }
        timeout(STEP, write.write_all(&receipt))
            .await
            .map_err(io::Error::other)??;
    }
    Ok(())
}

#[derive(Deserialize)]
struct Receipt {
    id: u64,
}

pub(crate) fn adapter(window: &CurrentWindow, socket: &Path, scope: Scope) -> Option<Command> {
    use std::os::unix::fs::MetadataExt;
    let stat = std::fs::symlink_metadata(socket).ok()?;
    let target = window.target();
    if !target
        .compositor
        .ends_with(&format!(":{}:{}", stat.dev(), stat.ino()))
    {
        return None;
    }
    let mut command = Command::new("/usr/bin/python3");
    command
        .args(["-I", "-B", "-c", include_str!("handoff_accessible.py")])
        .arg(socket)
        .args([
            stat.dev().to_string(),
            stat.ino().to_string(),
            target.pid.to_string(),
            target.process_start.to_string(),
            target.surface.to_string(),
            window.workspace().to_string(),
            std::process::id().to_string(),
            window.app_id.clone(),
            window.executable.0.to_string(),
            window.executable.1.to_string(),
            scope.as_str().to_owned(),
        ])
        .env_clear()
        .env(
            "DBUS_SESSION_BUS_ADDRESS",
            std::env::var_os("DBUS_SESSION_BUS_ADDRESS")?,
        );
    Some(command)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scope_no_replay_no_extra_fields() {
        let parse = |s: &str| serde_json::from_str::<Request>(s).unwrap();
        let read = parse(r#"{"id":1,"op":"inspect"}"#);
        assert!(read.permit(Scope::Inspect, 0));
        assert!(!read.permit(Scope::Edit, 1));
        let activate = parse(r#"{"id":2,"op":"activate","handle":"n:2"}"#);
        assert!(!activate.permit(Scope::Inspect, 0));
        assert!(activate.permit(Scope::Activate, 1));
        let edit = parse(r#"{"id":3,"op":"replace_text","handle":"n:3","text":"a"}"#);
        assert!(!edit.permit(Scope::Activate, 0));
        assert!(edit.permit(Scope::Edit, 2));
        assert!(
            serde_json::from_str::<Request>(r#"{"id":1,"op":"inspect","target":"other"}"#).is_err()
        );
        assert!(
            !parse(r#"{"id":1,"op":"activate","handle":"foo bar"}"#).permit(Scope::Activate, 0)
        );
    }

    #[tokio::test]
    async fn framing_rejects_oversize_and_truncated_messages() {
        assert_eq!(
            limited_line(&mut BufReader::new(&b"abcd\nx\n"[..]), 5)
                .await
                .unwrap(),
            Some(b"abcd\n".to_vec())
        );
        assert!(
            limited_line(&mut BufReader::new(&b"abcd\n"[..]), 4)
                .await
                .is_err()
        );
        assert!(
            limited_line(&mut BufReader::new(&b"abc"[..]), 4)
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn premature_data_and_disconnect_fail_closed() {
        let (left, mut right) = UnixStream::pair().unwrap();
        let conn = RequestConnection {
            scope: Scope::Inspect,
            stream: left,
        };
        assert!(conn.still_waiting());
        right.write_all(b"premature").await.unwrap();
        assert!(!conn.still_waiting());
        drop(right);
        assert!(!conn.still_waiting());
    }
}

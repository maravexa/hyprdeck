//! Per-user single-instance control channel.

use std::fs;
use std::io;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::PathBuf;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{UnixListener, UnixStream};

use crate::handoff_protocol::{RequestConnection, Scope};

const REFRESH_COMMAND: &[u8] = b"refresh\n";
const AGENT_RELOAD: &str = "agent-reload ";
const MAX_AGENT_METADATA_BYTES: usize = 1_024;
const AGENT_RELOAD_ACK: &[u8; 3] = b"ok\n";
pub(crate) const AGENT_RELOAD_TIMEOUT: Duration = Duration::from_secs(3);

/// Display-only metadata supplied explicitly by a local reload caller.
#[derive(Default, serde::Deserialize, serde::Serialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct AgentReload {
    pub(crate) agent: Option<String>,
    pub(crate) reason: Option<String>,
    pub(crate) revision: Option<String>,
}

impl AgentReload {
    pub(crate) fn validate(mut self) -> io::Result<Self> {
        for (field, limit) in [
            (&mut self.agent, 64),
            (&mut self.reason, 240),
            (&mut self.revision, 64),
        ] {
            if let Some(value) = field {
                let trimmed = value.trim();
                if value.len() > limit
                    || value.chars().any(|c| {
                        c.is_control()
                            || matches!(c, '\u{061c}' | '\u{200e}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
                    })
                {
                    return Err(io::Error::new(io::ErrorKind::InvalidInput, "invalid reload metadata"));
                }
                *field = (!trimmed.is_empty()).then(|| trimmed.to_owned());
            }
        }
        Ok(self)
    }

    pub(crate) fn display_lines(&self) -> impl Iterator<Item = String> + '_ {
        [
            ("Agent", self.agent.as_deref()),
            ("Reason", self.reason.as_deref()),
            ("Revision", self.revision.as_deref()),
        ]
        .into_iter()
        .filter_map(|(label, value)| value.map(|value| format!("{label}: {value}")))
    }
}

pub(crate) async fn acknowledge_agent_reload(mut stream: UnixStream) {
    let _ = tokio::time::timeout(
        Duration::from_millis(100),
        stream.write_all(AGENT_RELOAD_ACK),
    )
    .await;
}

const WINDOW_OFFER: &str = "offer-window ";

#[derive(Clone, Copy, Debug, clap::ValueEnum)]
pub(crate) enum DrawerCommand {
    ToggleRun,
    ToggleDaemons,
    NextWindow,
    PreviousWindow,
    CommitWindow,
}

impl DrawerCommand {
    fn token(self) -> &'static str {
        match self {
            Self::ToggleRun => "run",
            Self::ToggleDaemons => "daemons",
            Self::NextWindow => "next",
            Self::PreviousWindow => "previous",
            Self::CommitWindow => "commit",
        }
    }

    fn parse(token: &str) -> Option<Self> {
        match token {
            "run" => Some(Self::ToggleRun),
            "daemons" => Some(Self::ToggleDaemons),
            "next" => Some(Self::NextWindow),
            "previous" => Some(Self::PreviousWindow),
            "commit" => Some(Self::CommitWindow),
            _ => None,
        }
    }
}

pub enum InstanceRequest {
    Drawer(DrawerCommand),
    Refresh,
    AgentRefresh(AgentReload, UnixStream),
    OfferWindow(RequestConnection),
    Unknown,
}

/// Result of attempting to claim HyprDeck's runtime control socket.
pub enum InstanceClaim {
    /// This process is the primary instance and owns the listener.
    Primary(InstanceControl),
    /// An existing process accepted a refresh request; this process should exit.
    RefreshedExisting,
}

/// Runtime listener owned for the lifetime of the primary HyprDeck process.
pub struct InstanceControl {
    listener: UnixListener,
    path: PathBuf,
}

impl InstanceControl {
    /// Claim the default per-user control socket or refresh its current owner.
    pub async fn claim_default(agent_reload: Option<&AgentReload>) -> io::Result<InstanceClaim> {
        let runtime = std::env::var_os("XDG_RUNTIME_DIR").ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                "XDG_RUNTIME_DIR is not set; cannot enforce single-instance operation",
            )
        })?;
        if agent_reload.is_some() {
            session_signature()?;
        }
        Self::claim_at(
            PathBuf::from(runtime).join("hyprdeck/control.sock"),
            agent_reload,
        )
        .await
    }

    async fn claim_at(
        path: PathBuf,
        agent_reload: Option<&AgentReload>,
    ) -> io::Result<InstanceClaim> {
        let parent = path.parent().ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "control socket has no parent")
        })?;
        fs::create_dir_all(parent)?;
        fs::set_permissions(parent, fs::Permissions::from_mode(0o700))?;

        match UnixListener::bind(&path) {
            Ok(listener) => Self::primary(listener, path),
            Err(error) if error.kind() == io::ErrorKind::AddrInUse => {
                match UnixStream::connect(&path).await {
                    Ok(mut stream) => {
                        if let Some(metadata) = agent_reload {
                            send_agent_reload(&mut stream, &session_signature()?, metadata).await?;
                        } else {
                            stream.write_all(REFRESH_COMMAND).await?;
                            stream.shutdown().await?;
                        }
                        Ok(InstanceClaim::RefreshedExisting)
                    }
                    Err(connect_error)
                        if matches!(
                            connect_error.kind(),
                            io::ErrorKind::ConnectionRefused | io::ErrorKind::NotFound
                        ) =>
                    {
                        // The previous process did not shut down cleanly and left
                        // its filesystem entry behind. Remove only this exact socket.
                        match fs::remove_file(&path) {
                            Ok(()) => {}
                            Err(remove_error) if remove_error.kind() == io::ErrorKind::NotFound => {
                            }
                            Err(remove_error) => return Err(remove_error),
                        }
                        let listener = UnixListener::bind(&path)?;
                        Self::primary(listener, path)
                    }
                    Err(connect_error) => Err(connect_error),
                }
            }
            Err(error) => Err(error),
        }
    }

    fn primary(listener: UnixListener, path: PathBuf) -> io::Result<InstanceClaim> {
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
        Ok(InstanceClaim::Primary(Self { listener, path }))
    }

    /// Open a retained connection. The returned stream has no authority
    /// unless the local panel acknowledges that exact connection after Allow.
    pub(crate) async fn request_window_offer(scope: Scope) -> io::Result<UnixStream> {
        let (mut stream, signature) = connect_to_panel().await?;
        stream
            .write_all(format!("{WINDOW_OFFER}{signature} {}\n", scope.as_str()).as_bytes())
            .await?;
        Ok(stream)
    }

    pub(crate) async fn request_drawer(command: DrawerCommand) -> io::Result<()> {
        let (mut stream, signature) = connect_to_panel().await?;
        stream
            .write_all(format!("drawer {signature} {}\n", command.token()).as_bytes())
            .await?;
        stream.shutdown().await
    }

    pub async fn receive_request(&self) -> io::Result<InstanceRequest> {
        self.receive_in_session(std::env::var("HYPRLAND_INSTANCE_SIGNATURE").ok().as_deref())
            .await
    }

    async fn receive_in_session(
        &self,
        current_signature: Option<&str>,
    ) -> io::Result<InstanceRequest> {
        let (mut stream, _) = self.listener.accept().await?;
        if stream.peer_cred()?.uid() != fs::metadata("/proc/self")?.uid() {
            return Ok(InstanceRequest::Unknown);
        }
        // Read exactly the bounded header, without buffering protocol or action
        // bytes that are not permitted to arrive before the consent click.
        let buffer = read_bounded_line(&mut stream, 160).await?;
        let Ok(command) = std::str::from_utf8(&buffer) else {
            return Ok(InstanceRequest::Unknown);
        };
        if command == "refresh\n" {
            return Ok(InstanceRequest::Refresh);
        }
        let Some(command) = command.strip_suffix('\n') else {
            return Ok(InstanceRequest::Unknown);
        };
        let current =
            |signature: &str| valid_signature(signature) && current_signature == Some(signature);
        if let Some((signature, token)) = command
            .strip_prefix("drawer ")
            .and_then(|tail| tail.split_once(' '))
            && current(signature)
            && let Some(command) = DrawerCommand::parse(token)
        {
            return Ok(InstanceRequest::Drawer(command));
        }
        if command.strip_prefix(AGENT_RELOAD).is_some_and(current) {
            let payload = read_bounded_line(&mut stream, MAX_AGENT_METADATA_BYTES).await?;
            if let Ok(metadata) = serde_json::from_slice::<AgentReload>(&payload)
                .map_err(io::Error::other)
                .and_then(AgentReload::validate)
            {
                return Ok(InstanceRequest::AgentRefresh(metadata, stream));
            }
            return Ok(InstanceRequest::Unknown);
        }
        if let Some((signature, scope)) = command
            .strip_prefix(WINDOW_OFFER)
            .and_then(|tail| tail.split_once(' '))
            && current(signature)
            && let Some(scope) = Scope::parse(scope)
        {
            return Ok(InstanceRequest::OfferWindow(RequestConnection {
                scope,
                stream,
            }));
        }
        Ok(InstanceRequest::Unknown)
    }
}

async fn read_bounded_line(stream: &mut UnixStream, limit: usize) -> io::Result<Vec<u8>> {
    tokio::time::timeout(Duration::from_millis(400), async {
        let mut buffer = Vec::with_capacity(limit);
        while buffer.len() < limit {
            let byte = stream.read_u8().await?;
            buffer.push(byte);
            if byte == b'\n' {
                return Ok(buffer);
            }
        }
        Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "control line too long",
        ))
    })
    .await
    .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "control request timed out"))?
}

async fn send_agent_reload(
    stream: &mut UnixStream,
    signature: &str,
    metadata: &AgentReload,
) -> io::Result<()> {
    if stream.peer_cred()?.uid() != fs::metadata("/proc/self")?.uid() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "wrong HyprDeck owner",
        ));
    }
    let payload = serde_json::to_vec(metadata)?;
    if payload.len() >= MAX_AGENT_METADATA_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "reload metadata too large",
        ));
    }
    tokio::time::timeout(AGENT_RELOAD_TIMEOUT + Duration::from_secs(1), async {
        stream
            .write_all(format!("{AGENT_RELOAD}{signature}\n").as_bytes())
            .await?;
        stream.write_all(&payload).await?;
        stream.write_all(b"\n").await?;
        stream.shutdown().await?;
        let mut reply = [0; AGENT_RELOAD_ACK.len()];
        stream.read_exact(&mut reply).await?;
        if &reply != AGENT_RELOAD_ACK {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "HyprDeck did not accept the reload",
            ));
        }
        Ok(())
    })
    .await
    .map_err(|_| {
        io::Error::new(
            io::ErrorKind::TimedOut,
            "no HyprDeck reload acknowledgement",
        )
    })?
}

fn session_signature() -> io::Result<String> {
    let signature = std::env::var("HYPRLAND_INSTANCE_SIGNATURE")
        .map_err(|_| io::Error::new(io::ErrorKind::NotFound, "no Hyprland instance"))?;
    if !valid_signature(&signature) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid compositor identity",
        ));
    }
    Ok(signature)
}

async fn connect_to_panel() -> io::Result<(UnixStream, String)> {
    let runtime = std::env::var_os("XDG_RUNTIME_DIR")
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no Wayland runtime"))?;
    let signature = session_signature()?;
    let stream = UnixStream::connect(PathBuf::from(runtime).join("hyprdeck/control.sock")).await?;
    if stream.peer_cred()?.uid() != fs::metadata("/proc/self")?.uid() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "wrong HyprDeck owner",
        ));
    }
    Ok((stream, signature))
}

fn valid_signature(signature: &str) -> bool {
    !signature.is_empty()
        && signature.len() <= 128
        && signature
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

impl Drop for InstanceControl {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn socket_path(name: &str) -> PathBuf {
        std::env::temp_dir()
            .join(format!(
                "hyprdeck-instance-{name}-{}-{}",
                std::process::id(),
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ))
            .join("control.sock")
    }

    #[tokio::test]
    async fn second_claim_refreshes_primary_instead_of_becoming_an_instance() {
        let path = socket_path("refresh");
        let primary = match InstanceControl::claim_at(path.clone(), None).await.unwrap() {
            InstanceClaim::Primary(control) => control,
            InstanceClaim::RefreshedExisting => panic!("first claim must become primary"),
        };

        assert!(matches!(
            InstanceControl::claim_at(path.clone(), None).await.unwrap(),
            InstanceClaim::RefreshedExisting
        ));
        assert!(matches!(
            primary.receive_request().await.unwrap(),
            InstanceRequest::Refresh
        ));

        drop(primary);
        let _ = fs::remove_dir(path.parent().unwrap());
    }

    #[tokio::test]
    async fn explicit_agent_refresh_waits_for_completion_receipt() {
        let path = socket_path("agent-reload");
        let InstanceClaim::Primary(primary) =
            InstanceControl::claim_at(path.clone(), None).await.unwrap()
        else {
            panic!("first claim must become primary");
        };
        let mut connection = UnixStream::connect(&path).await.unwrap();
        let caller = tokio::spawn(async move {
            send_agent_reload(
                &mut connection,
                "fixture",
                &AgentReload {
                    agent: Some("Sentinel".into()),
                    reason: Some("<b>literal</b>; $(do-not-execute)".into()),
                    revision: Some("1deca57".into()),
                },
            )
            .await
        });
        let InstanceRequest::AgentRefresh(metadata, reply) =
            primary.receive_in_session(Some("fixture")).await.unwrap()
        else {
            panic!("expected agent refresh");
        };
        assert!(!caller.is_finished());
        assert_eq!(
            metadata.display_lines().collect::<Vec<_>>(),
            [
                "Agent: Sentinel",
                "Reason: <b>literal</b>; $(do-not-execute)",
                "Revision: 1deca57",
            ]
        );
        acknowledge_agent_reload(reply).await;
        caller.await.unwrap().unwrap();
        drop(primary);
        let _ = fs::remove_dir(path.parent().unwrap());
    }

    #[tokio::test]
    async fn reload_requires_the_current_session_and_bounded_plain_metadata() {
        let path = socket_path("agent-invalid");
        let InstanceClaim::Primary(primary) =
            InstanceControl::claim_at(path.clone(), None).await.unwrap()
        else {
            panic!("first claim must become primary");
        };
        for request in [
            b"agent-reload wrong-session\n{}\n".as_slice(),
            b"agent-reload fixture\n{\"command\":\"exec\"}\n".as_slice(),
            b"agent-reload fixture\n{\"reason\":\"bad\\nnewline\"}\n".as_slice(),
        ] {
            let mut caller = UnixStream::connect(&path).await.unwrap();
            caller.write_all(request).await.unwrap();
            assert!(matches!(
                primary.receive_in_session(Some("fixture")).await.unwrap(),
                InstanceRequest::Unknown
            ));
        }
        let mut caller = UnixStream::connect(&path).await.unwrap();
        caller.write_all(b"agent-reload fixture\n").await.unwrap();
        caller
            .write_all(&[b'a'; MAX_AGENT_METADATA_BYTES])
            .await
            .unwrap();
        assert!(matches!(primary.receive_in_session(Some("fixture")).await,
            Err(e) if e.kind() == io::ErrorKind::InvalidData));
        assert!(
            AgentReload {
                reason: Some("z".repeat(241)),
                ..Default::default()
            }
            .validate()
            .is_err()
        );
        assert!(
            AgentReload {
                reason: Some("test\u{202e}reorder".into()),
                ..Default::default()
            }
            .validate()
            .is_err()
        );
        drop(primary);
        let _ = fs::remove_dir(path.parent().unwrap());
    }

    #[tokio::test]
    async fn stale_socket_is_reclaimed() {
        let path = socket_path("stale");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let stale = std::os::unix::net::UnixListener::bind(&path).unwrap();
        drop(stale);

        let primary = match InstanceControl::claim_at(path.clone(), None).await.unwrap() {
            InstanceClaim::Primary(control) => control,
            InstanceClaim::RefreshedExisting => panic!("stale socket must be reclaimed"),
        };
        drop(primary);
        let _ = fs::remove_dir(path.parent().unwrap());
    }

    #[test]
    fn socket_parent_is_private() {
        let path = socket_path("permissions");
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let primary = match runtime
            .block_on(InstanceControl::claim_at(path.clone(), None))
            .unwrap()
        {
            InstanceClaim::Primary(control) => control,
            InstanceClaim::RefreshedExisting => panic!("first claim must become primary"),
        };
        let mode = fs::metadata(path.parent().unwrap())
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o700);
        drop(primary);
        let _ = fs::remove_dir(path.parent().unwrap());
    }
}

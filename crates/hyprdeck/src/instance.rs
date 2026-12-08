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
const WINDOW_OFFER: &str = "offer-window ";

pub enum InstanceRequest {
    Refresh,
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
    pub async fn claim_default() -> io::Result<InstanceClaim> {
        let runtime = std::env::var_os("XDG_RUNTIME_DIR").ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                "XDG_RUNTIME_DIR is not set; cannot enforce single-instance operation",
            )
        })?;
        Self::claim_at(PathBuf::from(runtime).join("hyprdeck/control.sock")).await
    }

    async fn claim_at(path: PathBuf) -> io::Result<InstanceClaim> {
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
                        stream.write_all(REFRESH_COMMAND).await?;
                        stream.shutdown().await?;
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

    pub async fn receive_request(&self) -> io::Result<InstanceRequest> {
        let (mut stream, _) = self.listener.accept().await?;
        if stream.peer_cred()?.uid() != fs::metadata("/proc/self")?.uid() {
            return Ok(InstanceRequest::Unknown);
        }
        // Read exactly the bounded header, without buffering protocol or action
        // bytes that are not permitted to arrive before the consent click.
        let buffer = tokio::time::timeout(Duration::from_millis(400), async {
            let mut buffer = Vec::with_capacity(160);
            while buffer.len() < 160 {
                let byte = stream.read_u8().await?;
                buffer.push(byte);
                if byte == b'\n' {
                    return Ok::<_, io::Error>(buffer);
                }
            }
            Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "control header too long",
            ))
        })
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "control request timed out"))??;
        let Ok(command) = std::str::from_utf8(&buffer) else {
            return Ok(InstanceRequest::Unknown);
        };
        if command == "refresh\n" {
            return Ok(InstanceRequest::Refresh);
        }
        let Some(command) = command.strip_suffix('\n') else {
            return Ok(InstanceRequest::Unknown);
        };
        let current = |signature: &str| {
            valid_signature(signature)
                && std::env::var("HYPRLAND_INSTANCE_SIGNATURE")
                    .is_ok_and(|value| value == signature)
        };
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

async fn connect_to_panel() -> io::Result<(UnixStream, String)> {
    let runtime = std::env::var_os("XDG_RUNTIME_DIR")
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no Wayland runtime"))?;
    let signature = std::env::var("HYPRLAND_INSTANCE_SIGNATURE")
        .map_err(|_| io::Error::new(io::ErrorKind::NotFound, "no Hyprland instance"))?;
    if !valid_signature(&signature) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid compositor identity",
        ));
    }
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
        let primary = match InstanceControl::claim_at(path.clone()).await.unwrap() {
            InstanceClaim::Primary(control) => control,
            InstanceClaim::RefreshedExisting => panic!("first claim must become primary"),
        };

        assert!(matches!(
            InstanceControl::claim_at(path.clone()).await.unwrap(),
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
    async fn stale_socket_is_reclaimed() {
        let path = socket_path("stale");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let stale = std::os::unix::net::UnixListener::bind(&path).unwrap();
        drop(stale);

        let primary = match InstanceControl::claim_at(path.clone()).await.unwrap() {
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
            .block_on(InstanceControl::claim_at(path.clone()))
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

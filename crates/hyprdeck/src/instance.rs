//! Per-user single-instance control channel.

use std::fs;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{UnixListener, UnixStream};

const REFRESH_COMMAND: &[u8] = b"refresh\n";
const CALCULATOR_OFFER: &str = "offer-calculator ";

pub enum InstanceRequest {
    Refresh,
    OfferCalculator,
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

    /// Requests can only create a local offer, never approve or invoke it.
    pub async fn request_calculator_offer() -> io::Result<()> {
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
        let mut stream =
            UnixStream::connect(PathBuf::from(runtime).join("hyprdeck/control.sock")).await?;
        stream
            .write_all(format!("{CALCULATOR_OFFER}{signature}\n").as_bytes())
            .await?;
        stream.shutdown().await
    }

    /// Validate one complete request, with no approval or invocation verbs.
    pub async fn receive_request(&self) -> io::Result<InstanceRequest> {
        let (mut stream, _) = self.listener.accept().await?;
        let mut buffer = Vec::with_capacity(161);
        let _ = tokio::time::timeout(
            Duration::from_millis(400),
            (&mut stream).take(161).read_to_end(&mut buffer),
        )
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "control request timed out"))??;
        match std::str::from_utf8(&buffer) {
            Ok("refresh\n") => Ok(InstanceRequest::Refresh),
            Ok(command) => {
                let signature = command
                    .strip_prefix(CALCULATOR_OFFER)
                    .and_then(|s| s.strip_suffix('\n'));
                if signature.is_some_and(|s| {
                    valid_signature(s)
                        && std::env::var("HYPRLAND_INSTANCE_SIGNATURE")
                            .is_ok_and(|value| value == s)
                }) {
                    Ok(InstanceRequest::OfferCalculator)
                } else {
                    Ok(InstanceRequest::Unknown)
                }
            }
            Err(_) => Ok(InstanceRequest::Unknown),
        }
    }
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

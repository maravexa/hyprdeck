//! Read-only current-window observation and one-shot local grant validation.
//!
//! The local panel owns the pending grant. No IPC method may invoke approval;
//! the intended caller is the panel button's Wayland pointer event.

use std::fs;
use std::num::{NonZeroU32, NonZeroU64};
use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde::Deserialize;
use tokio::time::timeout;

use crate::Rect;
use crate::handoff::{HandoffTarget, TargetObservation};
use crate::ipc::{CommandClient, command_socket_path};

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum GrantError {
    #[error("the current compositor is unavailable")]
    CompositorUnavailable,
    #[error("the current window could not be identified")]
    WindowUnavailable,
    #[error("the active window is not eligible for this handoff")]
    UnsupportedApp,
    #[error("the grant expired or the active window changed")]
    Changed,
}

struct SocketIdentity {
    path: PathBuf,
    instance: String,
    device: u64,
    inode: u64,
}

impl SocketIdentity {
    fn current() -> Result<Self, GrantError> {
        let path = command_socket_path().map_err(|_| GrantError::CompositorUnavailable)?;
        let instance = path
            .parent()
            .and_then(|p| p.file_name())
            .and_then(|p| p.to_str())
            .filter(|s| !s.is_empty() && s.len() <= 128)
            .ok_or(GrantError::CompositorUnavailable)?
            .to_owned();
        let meta = fs::symlink_metadata(&path).map_err(|_| GrantError::CompositorUnavailable)?;
        if !meta.file_type().is_socket() || !own_uid(meta.uid()) {
            return Err(GrantError::CompositorUnavailable);
        }
        Ok(Self {
            path,
            instance,
            device: meta.dev(),
            inode: meta.ino(),
        })
    }

    fn same_socket(&self) -> bool {
        fs::symlink_metadata(&self.path).is_ok_and(|meta| {
            meta.file_type().is_socket()
                && own_uid(meta.uid())
                && meta.dev() == self.device
                && meta.ino() == self.inode
        })
    }

    fn key(&self) -> String {
        format!("{}:{}:{}", self.instance, self.device, self.inode)
    }
}

fn own_uid(uid: u32) -> bool {
    fs::metadata("/proc/self").is_ok_and(|meta| meta.uid() == uid)
}

fn process_birth(pid: NonZeroU32) -> Option<NonZeroU64> {
    let parent = PathBuf::from(format!("/proc/{pid}"));
    if !own_uid(fs::metadata(&parent).ok()?.uid()) {
        return None;
    }
    let stat = fs::read_to_string(parent.join("stat")).ok()?;
    stat.rsplit_once(')')?
        .1
        .split_whitespace()
        .nth(19)?
        .parse()
        .ok()
}

fn is_reviewed_executable(pid: NonZeroU32, registered: &Path) -> bool {
    let Ok(registered) = fs::canonicalize(registered) else {
        return false;
    };
    // Match a specific packaged binary, never a script, mutable user file,
    // arbitrary client-supplied path, or an accessibility class alone.
    let proc_exe = PathBuf::from(format!("/proc/{pid}/exe"));
    let Ok(path) = fs::read_link(&proc_exe) else {
        return false;
    };
    if path != registered {
        return false;
    }
    fs::metadata(&proc_exe).is_ok_and(|running| {
        running.is_file()
            && running.uid() == 0
            && running.permissions().mode() & 0o022 == 0
            && fs::metadata(registered).is_ok_and(|current| {
                running.dev() == current.dev() && running.ino() == current.ino()
            })
    })
}

#[derive(Deserialize, Eq, PartialEq)]
struct Active {
    address: String,
    pid: NonZeroU32,
    class: String,
    mapped: bool,
    hidden: bool,
    xwayland: bool,
    at: [i32; 2],
    size: [i32; 2],
    workspace: ActiveWorkspace,
    #[serde(default)]
    monitor: Option<i32>,
}

#[derive(Deserialize, Eq, PartialEq)]
struct ActiveWorkspace {
    id: i32,
}

impl Active {
    fn verify(&self, reviewed_app_id: Option<&str>) -> Result<NonZeroU64, GrantError> {
        if self.xwayland
            || reviewed_app_id.is_some_and(|id| self.class != id)
            || !valid_app_id(&self.class)
        {
            return Err(GrantError::UnsupportedApp);
        }
        if !self.mapped || self.hidden || self.size.iter().any(|x| *x <= 0) {
            return Err(GrantError::WindowUnavailable);
        }
        u64::from_str_radix(
            self.address
                .strip_prefix("0x")
                .ok_or(GrantError::WindowUnavailable)?,
            16,
        )
        .ok()
        .and_then(NonZeroU64::new)
        .ok_or(GrantError::WindowUnavailable)
    }
}

fn valid_app_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 96
        && id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-' | b'_'))
}

fn process_executable(pid: NonZeroU32) -> Option<(u64, u64)> {
    let file = fs::metadata(format!("/proc/{pid}/exe")).ok()?;
    file.is_file().then(|| (file.dev(), file.ino()))
}

#[derive(Debug)]
pub struct CurrentWindow {
    authority: HandoffTarget,
    workspace: i32,
    pub monitor_id: Option<i32>,
    pub bounds: Rect,
    pub app_id: String,
    pub executable: (u64, u64),
}

impl CurrentWindow {
    pub fn target(&self) -> &HandoffTarget {
        &self.authority
    }

    pub fn workspace(&self) -> i32 {
        self.workspace
    }

    pub fn observation(&self) -> TargetObservation<'_> {
        TargetObservation::Visible {
            identity: &self.authority,
            workspace: self.workspace,
            focused: true,
        }
    }
}

/// Obtain a fresh sample of the precisely reviewed app. Never uses the title or
/// focused-client cache. Collect no window content. Verify the process birth,
/// active window and compositor socket twice, under a short total deadline.
///
/// This is not an atomic compositor focus lock. A real adapter must do its own
/// last-moment re-observation and dispatch only to a uniquely bound app element.
pub async fn observe_reviewed_window(
    reviewed_app_id: &'static str,
    reviewed_executable: &'static Path,
) -> Result<CurrentWindow, GrantError> {
    observe(|active| {
        if is_reviewed_executable(active.pid, reviewed_executable) {
            active.verify(Some(reviewed_app_id))
        } else {
            Err(GrantError::UnsupportedApp)
        }
    })
    .await
}

/// For the explicit local window picker, an exact app ID, PID birth and
/// executable inode come from the compositor/process, never the requester.
pub async fn observe_selectable_window() -> Result<CurrentWindow, GrantError> {
    observe(|active| active.verify(None)).await
}

async fn observe(
    verify: impl Fn(&Active) -> Result<NonZeroU64, GrantError>,
) -> Result<CurrentWindow, GrantError> {
    let socket = SocketIdentity::current()?;
    let client = CommandClient::new(socket.path.clone());
    timeout(Duration::from_millis(350), async {
        let query = || async {
            let json = client
                .request("j/activewindow")
                .await
                .map_err(|_| GrantError::CompositorUnavailable)?;
            serde_json::from_str::<Active>(&json).map_err(|_| GrantError::WindowUnavailable)
        };
        let current = query().await?;
        let surface = verify(&current)?;
        let executable = process_executable(current.pid).ok_or(GrantError::WindowUnavailable)?;
        let process_start = process_birth(current.pid).ok_or(GrantError::WindowUnavailable)?;
        let clients = client
            .request("j/clients")
            .await
            .map_err(|_| GrantError::CompositorUnavailable)?;
        let clients: Vec<Active> =
            serde_json::from_str(&clients).map_err(|_| GrantError::WindowUnavailable)?;
        if clients
            .iter()
            .filter(|window| window.pid == current.pid && window.mapped && !window.xwayland)
            .count()
            != 1
            || query().await? != current
            || process_birth(current.pid) != Some(process_start)
            || verify(&current).is_err()
            || process_executable(current.pid) != Some(executable)
            || !socket.same_socket()
        {
            return Err(GrantError::Changed);
        }
        Ok(CurrentWindow {
            authority: HandoffTarget {
                compositor: socket.key(),
                surface,
                pid: current.pid,
                process_start,
            },
            app_id: current.class,
            executable,
            workspace: current.workspace.id,
            monitor_id: current.monitor,
            bounds: Rect::new(
                current.at[0] as f32,
                current.at[1] as f32,
                current.size[0] as f32,
                current.size[1] as f32,
            ),
        })
    })
    .await
    .map_err(|_| GrantError::CompositorUnavailable)?
}

/// One-shot approval data held by the local grant button. Dropping an unclicked
/// button drops the proposal. A failed or expired press cannot be retried.
pub struct PendingLocalGrant {
    target: HandoffTarget,
    workspace: i32,
    app_id: String,
    executable: (u64, u64),
    deadline: Instant,
}

impl PendingLocalGrant {
    pub fn new(current: &CurrentWindow, now: Instant) -> Self {
        Self {
            target: current.authority.clone(),
            workspace: current.workspace,
            app_id: current.app_id.clone(),
            executable: current.executable,
            deadline: now + Duration::from_secs(20),
        }
    }

    /// Use only after the actual local grant button receives its click.
    pub fn approve_click(self, fresh: &CurrentWindow, now: Instant) -> Result<(), GrantError> {
        if now >= self.deadline
            || self.target != fresh.authority
            || self.workspace != fresh.workspace
            || self.app_id != fresh.app_id
            || self.executable != fresh.executable
        {
            return Err(GrantError::Changed);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> Active {
        serde_json::from_str(r#"{"address":"0x702a","pid":7,"class":"reviewed.id","mapped":true,"hidden":false,"xwayland":false,"at":[-3,4],"size":[80,90],"workspace":{"id":2},"title":"ignored"}"#).unwrap()
    }

    fn window() -> CurrentWindow {
        CurrentWindow {
            authority: HandoffTarget {
                compositor: "fixture:1:2".into(),
                surface: NonZeroU64::new(0x702a).unwrap(),
                pid: NonZeroU32::new(7).unwrap(),
                process_start: NonZeroU64::new(100).unwrap(),
            },
            workspace: 2,
            monitor_id: Some(0),
            bounds: Rect::new(-3.0, 4.0, 80.0, 90.0),
            app_id: "reviewed.id".to_owned(),
            executable: (8, 20),
        }
    }

    #[test]
    fn app_identity_is_exact_and_rejects_non_native_or_invisible_windows() {
        let mut active = fixture();
        assert_eq!(active.verify(Some("reviewed.id")).unwrap().get(), 0x702a);
        assert_eq!(
            active.verify(Some("Reviewed.ID")),
            Err(GrantError::UnsupportedApp)
        );
        active.xwayland = true;
        assert_eq!(
            active.verify(Some("reviewed.id")),
            Err(GrantError::UnsupportedApp)
        );
        active.xwayland = false;
        active.hidden = true;
        assert_eq!(
            active.verify(Some("reviewed.id")),
            Err(GrantError::WindowUnavailable)
        );
        active.hidden = false;
        active.address = "0x0".into();
        assert_eq!(
            active.verify(Some("reviewed.id")),
            Err(GrantError::WindowUnavailable)
        );
    }

    #[test]
    fn named_adapter_cannot_target_an_arbitrary_executable() {
        let mut child = std::process::Command::new("/bin/sleep")
            .arg("30")
            .spawn()
            .unwrap();
        let pid = NonZeroU32::new(child.id()).unwrap();
        assert!(is_reviewed_executable(pid, Path::new("/bin/sleep")));
        assert!(!is_reviewed_executable(pid, Path::new("/bin/cat")));
        assert!(!is_reviewed_executable(pid, Path::new("/not-installed")));
        child.kill().unwrap();
        child.wait().unwrap();
        assert!(!is_reviewed_executable(pid, Path::new("/bin/sleep")));
    }

    #[test]
    fn a_grant_click_cannot_reuse_the_proposal_for_a_changed_target() {
        let now = Instant::now();
        let original = window();
        assert!(
            PendingLocalGrant::new(&original, now)
                .approve_click(&original, now)
                .is_ok()
        );
        for changed in [
            CurrentWindow {
                app_id: "different.app".to_owned(),
                ..window()
            },
            CurrentWindow {
                executable: (8, 21),
                ..window()
            },
            CurrentWindow {
                workspace: 9,
                ..window()
            },
            CurrentWindow {
                authority: HandoffTarget {
                    process_start: NonZeroU64::new(111).unwrap(),
                    ..window().authority
                },
                ..window()
            },
            CurrentWindow {
                authority: HandoffTarget {
                    surface: NonZeroU64::new(111).unwrap(),
                    ..window().authority
                },
                ..window()
            },
            CurrentWindow {
                authority: HandoffTarget {
                    compositor: "fixture:1:3".into(),
                    ..window().authority
                },
                ..window()
            },
            CurrentWindow {
                authority: HandoffTarget {
                    pid: NonZeroU32::new(111).unwrap(),
                    ..window().authority
                },
                ..window()
            },
        ] {
            assert_eq!(
                PendingLocalGrant::new(&original, now).approve_click(&changed, now),
                Err(GrantError::Changed)
            );
        }
        assert_eq!(
            PendingLocalGrant::new(&original, now)
                .approve_click(&original, now + Duration::from_secs(20)),
            Err(GrantError::Changed)
        );
    }
}

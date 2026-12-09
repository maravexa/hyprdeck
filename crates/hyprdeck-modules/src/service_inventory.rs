//! Read-only systemd snapshot and cgroup helpers for the Daemons drawer.

use std::fs::File;
use std::io::{self, Read};
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc,
};
use std::thread;
use std::time::{Duration, Instant};

pub(crate) const SCOPE_LIMIT: usize = 512;
const OUTPUT_LIMIT: usize = 512 * 1024;
const CPU_MAX_SAMPLE_AGE: Duration = Duration::from_secs(60);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) enum ServiceScope {
    User,
    System,
}

impl ServiceScope {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::User => "User",
            Self::System => "System",
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct ProcessRow {
    pub(crate) pid: u32,
    pub(crate) name: String,
    pub(crate) cpu_seconds: Option<u64>,
    pub(crate) resident_bytes: Option<u64>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct ServiceMetrics {
    /// Percentage of one logical CPU; can exceed 100% for a multithreaded unit.
    pub(crate) cpu_percent: Option<f64>,
    pub(crate) memory_bytes: Option<u64>,
}

pub(crate) fn valid_unit(id: &str) -> bool {
    id.ends_with(".service")
        && id.len() <= 255
        && id.bytes().all(|c| {
            c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b'-' | b'@' | b'\\' | b':')
        })
}

fn clean_cgroup(path: &str) -> bool {
    path.starts_with('/')
        && path.len() > 1
        && path.len() < 4096
        && !path.chars().any(char::is_control)
        && path[1..]
            .split('/')
            .all(|part| !matches!(part, "" | "." | ".."))
        && Path::new(path)
            .components()
            .skip(1)
            .all(|part| matches!(part, Component::Normal(_)))
}

pub(crate) fn run_systemctl(
    scope: ServiceScope,
    cancel: &AtomicBool,
    args: &[&str],
    timeout: Duration,
) -> io::Result<(Vec<u8>, bool)> {
    if cancel.load(Ordering::Relaxed) {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "service query cancelled",
        ));
    }
    let mut command = Command::new("systemctl");
    if scope == ServiceScope::User {
        command.arg("--user");
    }
    let mut child = command
        .args(["--no-pager", "--no-ask-password"])
        .args(args)
        .env("LC_ALL", "C")
        .env("SYSTEMD_COLORS", "0")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()?;
    let stdout = child.stdout.take().expect("piped stdout");
    let (tx, rx) = mpsc::sync_channel(1);
    if let Err(err) = thread::Builder::new().spawn(move || {
        let mut bytes = Vec::new();
        let result = stdout
            .take((OUTPUT_LIMIT + 1) as u64)
            .read_to_end(&mut bytes)
            .map(|_| bytes);
        let _ = tx.send(result);
    }) {
        let _ = child.kill();
        let _ = child.wait();
        return Err(err);
    }
    let end = Instant::now() + timeout;
    loop {
        if cancel.load(Ordering::Relaxed) || Instant::now() >= end {
            let _ = child.kill();
            let _ = child.wait();
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "service query ended",
            ));
        }
        match child.try_wait() {
            Ok(Some(status)) => {
                let mut bytes = rx
                    .recv_timeout(end.saturating_duration_since(Instant::now()))
                    .map_err(|_| io::Error::other("service query output unavailable"))??;
                if bytes.len() > OUTPUT_LIMIT {
                    // The reader can close the pipe mid-record at the byte ceiling.
                    // Keep complete service blocks and report the partial inventory.
                    let complete = bytes[..OUTPUT_LIMIT]
                        .iter()
                        .rposition(|&byte| byte == b'\n')
                        .map_or(0, |index| index + 1);
                    bytes.truncate(complete);
                    return Ok((bytes, true));
                }
                if !status.success() {
                    return Err(io::Error::other("systemd service list unavailable"));
                }
                return Ok((bytes, false));
            }
            Ok(None) => thread::sleep(Duration::from_millis(20)),
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(error);
            }
        }
    }
}

pub(crate) fn read_bounded(path: &Path, limit: usize) -> Option<String> {
    let mut text = String::new();
    File::open(path)
        .ok()?
        .take(limit as u64)
        .read_to_string(&mut text)
        .ok()?;
    Some(text)
}

#[derive(Clone, Copy)]
pub(crate) struct CpuReading {
    identity: (u64, u64),
    usage_usec: u64,
    at: Instant,
}

impl CpuReading {
    pub(crate) fn delta_since(self, before: Self) -> Option<(u64, Duration)> {
        if self.identity != before.identity {
            return None;
        }
        let elapsed = self.at.checked_duration_since(before.at)?;
        if elapsed.is_zero() || elapsed > CPU_MAX_SAMPLE_AGE {
            return None;
        }
        let delta = self.usage_usec.checked_sub(before.usage_usec)?;
        Some((delta, elapsed))
    }

    #[cfg(test)]
    fn percent_since(self, before: Self) -> Option<f64> {
        let (delta, elapsed) = self.delta_since(before)?;
        Some(delta as f64 / (elapsed.as_secs_f64() * 10_000.))
    }
}

fn parse_cpu_usage(text: &str) -> Option<u64> {
    text.lines().find_map(|line| {
        let mut fields = line.split_ascii_whitespace();
        if fields.next()? != "usage_usec" {
            return None;
        }
        fields.next()?.parse().ok()
    })
}

pub(crate) fn read_cpu(dir: &Path) -> Option<CpuReading> {
    let file = File::open(dir.join("cpu.stat")).ok()?;
    let metadata = file.metadata().ok()?;
    let mut text = String::new();
    let started = Instant::now();
    file.take(1024).read_to_string(&mut text).ok()?;
    // Bracket the syscall so time spent opening/statting the file isn't counted.
    let at = started + started.elapsed() / 2;
    Some(CpuReading {
        identity: (metadata.dev(), metadata.ino()),
        usage_usec: parse_cpu_usage(&text)?,
        at,
    })
}

pub(crate) fn cgroup_dir(root: &Path, label: &str) -> Option<PathBuf> {
    clean_cgroup(label).then(|| root.join(label.trim_start_matches('/')))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cpu_percent_preserves_idle_and_multicore_and_rejects_replaced_or_reset_cgroups() {
        let before = CpuReading {
            identity: (1, 2),
            usage_usec: 1_000_000,
            at: Instant::now(),
        };
        let idle = CpuReading {
            at: before.at + Duration::from_millis(250),
            ..before
        };
        assert_eq!(idle.percent_since(before), Some(0.));
        let busy = CpuReading {
            usage_usec: 1_500_000,
            ..idle
        };
        assert_eq!(busy.percent_since(before), Some(200.));
        assert_eq!(
            CpuReading {
                identity: (1, 3),
                ..busy
            }
            .percent_since(before),
            None
        );
        assert_eq!(
            CpuReading {
                usage_usec: 500_000,
                ..idle
            }
            .percent_since(before),
            None
        );
        assert_eq!(before.percent_since(before), None);
        assert_eq!(
            CpuReading {
                at: before.at + Duration::from_secs(61),
                ..busy
            }
            .percent_since(before),
            None
        );
        assert_eq!(
            parse_cpu_usage("user_usec 500\nusage_usec 0\nsystem_usec 1104\n"),
            Some(0)
        );
        assert_eq!(parse_cpu_usage("usage_usec nan\nuser_usec 42\n"), None);
        assert_eq!(parse_cpu_usage("user_usec 42\n"), None);
    }
}

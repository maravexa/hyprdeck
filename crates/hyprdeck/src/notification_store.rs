//! Private local persistence. No new notification service or network sink.
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use hyprdeck_core::notification_history::{HISTORY_LIMIT, HistoryCard, NotificationHistory};
use serde::{Deserialize, Serialize};
use tokio::sync::watch;

const MAX_BYTES: u64 = 2 * 1024 * 1024;

#[derive(Deserialize, Serialize)]
struct Data<T> {
    version: u32,
    cards: T,
}

pub(crate) fn load() -> (NotificationHistory, Option<Writer>) {
    let result = (|| {
        let root = std::env::var_os("XDG_STATE_HOME")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .or_else(|| {
                std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/state"))
            })
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no state directory"))?;
        let dir = root.join("hyprdeck-notification-history");
        DirBuilder::new().recursive(true).mode(0o700).create(&dir)?;
        check_directory(&dir)?;
        let path = dir.join("history.json");
        let history = NotificationHistory::restore(read_cards(&path)?);
        Ok::<_, io::Error>((history, Writer::start(path)))
    })();
    match result {
        Ok((history, writer)) => (history, Some(writer)),
        Err(error) => {
            // Never include notification text or overwrite unexpected files.
            tracing::warn!(kind = ?error.kind(), "notification history persistence unavailable");
            (NotificationHistory::default(), None)
        }
    }
}

fn owner() -> io::Result<u32> {
    Ok(fs::metadata("/proc/self")?.uid())
}

fn check_directory(dir: &Path) -> io::Result<()> {
    let meta = fs::symlink_metadata(dir)?;
    if !meta.is_dir() || meta.uid() != owner()? || meta.mode() & 0o077 != 0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "notification directory is not private",
        ));
    }
    Ok(())
}

fn check_file(info: &fs::Metadata) -> io::Result<()> {
    if !info.is_file() || info.uid() != owner()? || info.mode() & 0o077 != 0 || info.nlink() != 1 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "notification file is not private",
        ));
    }
    Ok(())
}

fn read_cards(path: &Path) -> io::Result<Vec<HistoryCard>> {
    let file = match OpenOptions::new()
        .read(true)
        .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK)
        .open(path)
    {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    check_file(&file.metadata()?)?;
    let mut bytes = Vec::new();
    file.take(MAX_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "notification file exceeds bound",
        ));
    }
    let data: Data<Vec<HistoryCard>> = serde_json::from_slice(&bytes)?;
    if data.version != 1 || data.cards.len() > HISTORY_LIMIT {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "unknown history format or size",
        ));
    }
    Ok(data.cards)
}

fn write_cards(path: &Path, cards: &[HistoryCard]) -> io::Result<()> {
    let dir = path
        .parent()
        .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
    check_directory(dir)?;
    match fs::symlink_metadata(path) {
        Ok(info) => check_file(&info)?,
        Err(error) if error.kind() == io::ErrorKind::NotFound => (),
        Err(error) => return Err(error),
    }
    let serial = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let tmp = dir.join(format!(".history-{}-{serial}", std::process::id()));
    let mut file = OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(&tmp)?;
    let result = (|| {
        serde_json::to_writer(&mut file, &Data { version: 1, cards })?;
        file.flush()?;
        file.sync_all()?;
        fs::rename(&tmp, path)?;
        File::open(dir)?.sync_all()
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

pub(crate) struct Writer {
    tx: watch::Sender<Arc<Vec<HistoryCard>>>,
    task: tokio::task::JoinHandle<()>,
    revision: u64,
}

impl Writer {
    fn start(path: PathBuf) -> Self {
        let (tx, mut rx) = watch::channel::<Arc<Vec<HistoryCard>>>(Arc::default());
        let task = tokio::spawn(async move {
            while rx.changed().await.is_ok() {
                let cards = Arc::clone(&rx.borrow_and_update());
                let path = path.clone();
                if !matches!(
                    tokio::task::spawn_blocking(move || write_cards(&path, &cards)).await,
                    Ok(Ok(()))
                ) {
                    tracing::warn!("could not persist private notification history");
                    break;
                }
            }
        });
        Self {
            tx,
            task,
            revision: 0,
        }
    }

    pub(crate) fn update(&mut self, history: &NotificationHistory) {
        let (revision, cards) = history.snapshot();
        if revision != self.revision {
            self.revision = revision;
            self.tx.send_replace(cards);
        }
    }

    pub(crate) async fn finish(self) {
        drop(self.tx);
        let _ = tokio::time::timeout(std::time::Duration::from_secs(2), self.task).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_json_roundtrip_and_symlink_refusal() {
        let serial = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir =
            std::env::temp_dir().join(format!("hyprdeck-store-{}-{serial}", std::process::id()));
        DirBuilder::new().mode(0o700).create(&dir).unwrap();
        let path = dir.join("history.json");
        let card = HistoryCard {
            key: 1,
            app: "Fixture".into(),
            icon: "playback".into(),
            desktop_entry: "Fixture".into(),
            received_unix: Some(1_796_764_444),
            summary: "Stored".into(),
            body: "Plain text".into(),
            agent_reload: false,
        };
        write_cards(&path, std::slice::from_ref(&card)).unwrap();
        assert_eq!(fs::metadata(&path).unwrap().mode() & 0o777, 0o600);
        assert_eq!(read_cards(&path).unwrap(), [card]);
        let link = dir.join("unexpected");
        std::os::unix::fs::symlink(&path, &link).unwrap();
        assert!(read_cards(&link).is_err());
        assert!(write_cards(&link, &[]).is_err());
        fs::remove_dir_all(dir).unwrap();
    }
}

//! Consumer for local HyprSaver's versioned raw frame pipe.
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use image::RgbaImage;
use tokio::io::AsyncReadExt;
use tokio::sync::{oneshot, watch};

#[derive(Clone, Debug, serde::Deserialize)]
pub(super) struct SaverCatalog {
    pub shaders: Vec<String>,
    pub palettes: Vec<String>,
    pub shader: String,
    pub palette: String,
}

impl SaverCatalog {
    pub fn read(command: PathBuf) -> std::sync::mpsc::Receiver<Option<Self>> {
        let (send, receive) = std::sync::mpsc::channel();
        let _ = std::thread::Builder::new()
            .name("hyprdeck-saver-catalog".into())
            .spawn(move || {
                let result = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .ok()
                    .and_then(|runtime| {
                        runtime.block_on(async {
                            let mut child = tokio::process::Command::new(command)
                                .arg("preview-catalog")
                                .stdin(Stdio::null())
                                .stderr(Stdio::null())
                                .stdout(Stdio::piped())
                                .kill_on_drop(true)
                                .spawn()
                                .ok()?;
                            let mut bytes = Vec::new();
                            let out = child.stdout.take()?;
                            tokio::time::timeout(Duration::from_secs(5), async {
                                const MAX: u64 = 65_536;
                                out.take(MAX + 1).read_to_end(&mut bytes).await.ok()?;
                                if bytes.len() as u64 > MAX || !child.wait().await.ok()?.success() {
                                    return None;
                                }
                                let catalog: Self = serde_json::from_slice(&bytes).ok()?;
                                (catalog.shaders.contains(&catalog.shader)
                                    && catalog.palettes.contains(&catalog.palette))
                                .then_some(catalog)
                            })
                            .await
                            .ok()
                            .flatten()
                        })
                    });
                let _ = send.send(result);
            });
        receive
    }
}

const MAGIC: [u8; 8] = *b"HSPR\x01\x00\x00\x00";
const SIDE: u32 = 128;
const FRAME_BYTES: usize = SIDE as usize * SIDE as usize * 4;
const HANDSHAKE: Duration = Duration::from_secs(8);
const FRAME_TIMEOUT: Duration = Duration::from_secs(3);

#[derive(Clone, Default)]
pub(super) enum StreamState {
    #[default]
    Starting,
    Live(Arc<RgbaImage>),
    Unavailable,
}

struct Worker {
    // Dropping the sender causes the worker to stop and reap its child.
    _stop: oneshot::Sender<()>,
    latest: watch::Receiver<StreamState>,
}

pub(super) struct SaverStream {
    command: PathBuf,
    selection: Vec<String>,
    worker: Option<Worker>,
    state: StreamState,
}

impl SaverStream {
    pub(super) fn new(command: PathBuf) -> Self {
        Self {
            command,
            selection: Vec::new(),
            worker: None,
            state: StreamState::Starting,
        }
    }

    pub(super) fn select(&mut self, shader: &str, palette: &str) {
        self.stop();
        self.selection = vec![
            "--shader".into(),
            shader.into(),
            "--palette".into(),
            palette.into(),
        ];
    }

    #[cfg(test)]
    pub(super) fn set_test_frame(&mut self, frame: RgbaImage) {
        self.state = StreamState::Live(Arc::new(frame));
    }

    pub(super) fn state(&self) -> &StreamState {
        &self.state
    }

    pub(super) fn stop(&mut self) -> bool {
        let was_running = self.worker.take().is_some();
        self.state = StreamState::Starting;
        was_running
    }

    pub(super) fn update(&mut self) -> bool {
        if self.worker.is_none() {
            if matches!(self.state, StreamState::Unavailable) {
                return false;
            }
            return self.launch();
        }
        let Some(worker) = &mut self.worker else {
            return false;
        };
        match worker.latest.has_changed() {
            Ok(false) => false,
            Ok(true) => {
                self.state = worker.latest.borrow_and_update().clone();
                true
            }
            Err(_) => {
                self.state = StreamState::Unavailable;
                self.worker = None;
                true
            }
        }
    }

    fn launch(&mut self) -> bool {
        let (stop, stopped) = oneshot::channel();
        let (tx, latest) = watch::channel(StreamState::Starting);
        let command = self.command.clone();
        let selection = self.selection.clone();
        if std::thread::Builder::new()
            .name("hyprdeck-saver-preview".into())
            .spawn(move || {
                if let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    runtime.block_on(run(command, selection, stopped, tx.clone()));
                }
                tx.send_replace(StreamState::Unavailable);
            })
            .is_ok()
        {
            self.worker = Some(Worker {
                _stop: stop,
                latest,
            });
        } else {
            self.state = StreamState::Unavailable;
        }
        true
    }
}

impl Drop for SaverStream {
    fn drop(&mut self) {
        self.stop();
    }
}

async fn read_stream(
    stdout: &mut (impl tokio::io::AsyncRead + Unpin),
    tx: &watch::Sender<StreamState>,
) -> Option<()> {
    let mut header = [0; MAGIC.len()];
    tokio::time::timeout(HANDSHAKE, stdout.read_exact(&mut header))
        .await
        .ok()?
        .ok()?;
    if header != MAGIC {
        return None;
    }
    loop {
        let mut rgba = vec![0; FRAME_BYTES];
        tokio::time::timeout(FRAME_TIMEOUT, stdout.read_exact(&mut rgba))
            .await
            .ok()?
            .ok()?;
        let frame = Arc::new(RgbaImage::from_raw(SIDE, SIDE, rgba)?);
        if tx.send(StreamState::Live(frame)).is_err() {
            return None;
        }
    }
}

async fn run(
    command: PathBuf,
    args: Vec<String>,
    mut stop: oneshot::Receiver<()>,
    tx: watch::Sender<StreamState>,
) {
    let Ok(mut child) = tokio::process::Command::new(command)
        .arg("preview-stream")
        .args(args)
        // Native sessions export Wayland/X11 selectors. Keep EGL strictly
        // off-screen instead of letting the driver's default select a display.
        .env("EGL_PLATFORM", "surfaceless")
        .env_remove("WAYLAND_DISPLAY")
        .env_remove("WAYLAND_SOCKET")
        .env_remove("DISPLAY")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
    else {
        return;
    };
    if let Some(mut stdout) = child.stdout.take() {
        tokio::select! {
            _ = &mut stop => {}
            _ = read_stream(&mut stdout, &tx) => {}
        }
    }
    let _ = child.start_kill();
    let _ = tokio::time::timeout(Duration::from_millis(600), child.wait()).await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::AsyncWriteExt;

    #[tokio::test]
    async fn frame_feed_is_bounded_to_latest_exact_rgba_frame() {
        let (mut write, mut read) = tokio::io::duplex(131_200);
        let (tx, mut rx) = watch::channel(StreamState::Starting);
        let writer = tokio::spawn(async move {
            write.write_all(&MAGIC).await.unwrap();
            write.write_all(&vec![31; FRAME_BYTES]).await.unwrap();
            write.write_all(&vec![67; FRAME_BYTES]).await.unwrap();
        });
        assert!(read_stream(&mut read, &tx).await.is_none());
        writer.await.unwrap();
        assert!(rx.has_changed().unwrap());
        let state = rx.borrow_and_update();
        let StreamState::Live(frame) = &*state else {
            panic!("expected real frame");
        };
        assert_eq!(frame.dimensions(), (SIDE, SIDE));
        assert_eq!(frame.get_pixel(0, 0).0, [67; 4]);
    }

    #[tokio::test]
    async fn rejects_unknown_protocol_without_decoding() {
        let (mut write, mut read) = tokio::io::duplex(8);
        write.write_all(b"bad data").await.unwrap();
        let (tx, rx) = watch::channel(StreamState::Starting);
        assert!(read_stream(&mut read, &tx).await.is_none());
        assert!(!rx.has_changed().unwrap());
    }
}

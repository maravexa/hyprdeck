//! Scoped, read-only toplevel thumbnails. Pixels are never written to disk.
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use hyprdeck_core::ipc::command::hyprctl;
use image::RgbaImage;
use serde::Deserialize;
use tokio::{io::AsyncReadExt, process::Command, sync::watch, task::JoinHandle, time};

const MAX_VISIBLE: usize = 8;
const MAX_BYTES: usize = 4 * 1024 * 1024;
const FRAME_BUDGET: Duration = Duration::from_millis(625);

static CAPTURE_SOCKET: OnceLock<PathBuf> = OnceLock::new();

/// Both current Hyprland image-copy paths share the issue fixed in v0.57.0.
/// Fail closed on older, unknown or prerelease compositors.
pub fn can_capture(tag: &str) -> bool {
    let tag = tag.trim().strip_prefix('v').unwrap_or(tag.trim());
    let mut parts = tag.split('.');
    let version = (
        parts.next().and_then(|x| x.parse::<u32>().ok()),
        parts.next().and_then(|x| x.parse::<u32>().ok()),
        parts.next().and_then(|x| x.parse::<u32>().ok()),
    );
    matches!(version, (Some(0), Some(57..), Some(_))) && parts.next().is_none()
}

pub fn enable(socket: PathBuf) {
    let _ = CAPTURE_SOCKET.set(socket);
}

#[derive(Default)]
struct Frames {
    revision: u64,
    images: HashMap<String, Arc<RgbaImage>>,
    ids: HashMap<String, String>,
}

pub(crate) struct PreviewSession {
    requested: watch::Sender<Vec<String>>,
    frames: Arc<Mutex<Frames>>,
    worker: JoinHandle<()>,
}
impl PreviewSession {
    pub fn start() -> Option<Self> {
        let socket = CAPTURE_SOCKET.get()?.clone();
        let path = std::env::var_os("PATH")?;
        if !std::env::split_paths(&path).any(|dir| dir.is_absolute() && dir.join("grim").is_file())
        {
            return None;
        }
        Some(Self::with_worker(socket))
    }

    fn with_worker(socket: PathBuf) -> Self {
        let (requested, receiver) = watch::channel(Vec::new());
        let frames = Arc::new(Mutex::new(Frames::default()));
        let worker = tokio::spawn(run(socket, receiver, frames.clone()));
        Self {
            requested,
            frames,
            worker,
        }
    }

    pub fn visible(&self, rows: Vec<String>) {
        let mut dedup = HashSet::new();
        let rows: Vec<_> = rows
            .into_iter()
            .filter(|r| dedup.insert(r.clone()))
            .take(MAX_VISIBLE)
            .collect();
        if *self.requested.borrow() == rows {
            return;
        }
        let mut state = self.frames.lock().unwrap_or_else(|e| e.into_inner());
        state.images.retain(|addr, _| rows.contains(addr));
        state.ids.retain(|addr, _| rows.contains(addr));
        drop(state);
        self.requested.send_replace(rows);
    }

    pub fn get(&self, addr: &str) -> Option<Arc<RgbaImage>> {
        self.frames
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .images
            .get(addr)
            .cloned()
    }

    pub fn revision(&self) -> u64 {
        self.frames
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .revision
    }
}

impl Drop for PreviewSession {
    fn drop(&mut self) {
        self.worker.abort();
        self.frames
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .images
            .clear();
    }
}

#[derive(Deserialize)]
struct Client {
    address: String,
    #[serde(default, rename = "stableId")]
    stable_id: String,
    #[serde(default)]
    mapped: bool,
    #[serde(default)]
    hidden: bool,
    #[serde(default = "no_monitor")]
    monitor: i32,
}
fn no_monitor() -> i32 {
    -1
}

fn exact_capture_ids(data: &str) -> HashMap<String, String> {
    let clients = serde_json::from_str::<Vec<Client>>(data).unwrap_or_default();
    let mut by_id = HashMap::new();
    let mut duplicates = HashSet::new();
    let mut addresses = HashSet::new();
    let mut duplicate_addresses = HashSet::new();
    for c in clients {
        if !c.mapped
            || c.hidden
            || c.monitor < 0
            || !(1..=16).contains(&c.stable_id.len())
            || !c.stable_id.bytes().all(|b| b.is_ascii_hexdigit())
        {
            continue;
        }
        let a = c
            .address
            .strip_prefix("0x")
            .unwrap_or(&c.address)
            .to_ascii_lowercase();
        let id = c.stable_id.to_ascii_lowercase();
        if !addresses.insert(a.clone()) {
            duplicate_addresses.insert(a.clone());
        }
        if by_id.insert(id.clone(), a).is_some() {
            duplicates.insert(id);
        }
    }
    by_id
        .into_iter()
        .filter(|(id, addr)| !duplicates.contains(id) && !duplicate_addresses.contains(addr))
        .map(|(id, addr)| (addr, id))
        .collect()
}

fn ppm(bytes: &[u8]) -> Option<RgbaImage> {
    // grim emits P6 with one whitespace after maxval. Do not trim raster bytes.
    let mut offset = 0;
    let mut token = || {
        while bytes.get(offset).is_some_and(u8::is_ascii_whitespace) {
            offset += 1;
        }
        let start = offset;
        while bytes.get(offset).is_some_and(|c| !c.is_ascii_whitespace()) {
            offset += 1;
        }
        std::str::from_utf8(bytes.get(start..offset)?).ok()
    };
    if token()? != "P6" {
        return None;
    }
    let width: u32 = token()?.parse().ok()?;
    let height: u32 = token()?.parse().ok()?;
    if token()? != "255" || width == 0 || height == 0 || width > 2048 || height > 2048 {
        return None;
    }
    let pixels = bytes.get(offset + 1..)?;
    let size = width.checked_mul(height)?.checked_mul(3)? as usize;
    if pixels.len() != size {
        return None;
    }
    Some(RgbaImage::from_fn(width, height, |x, y| {
        let i = ((y * width + x) * 3) as usize;
        image::Rgba([pixels[i], pixels[i + 1], pixels[i + 2], 255])
    }))
}

async fn capture(id: &str) -> Option<RgbaImage> {
    time::timeout(FRAME_BUDGET, async {
        let mut process = Command::new("grim")
            .args(["-T", id, "-s", "0.20", "-t", "ppm", "-"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .ok()?;
        let mut output = Vec::new();
        process
            .stdout
            .take()?
            .take((MAX_BYTES + 1) as u64)
            .read_to_end(&mut output)
            .await
            .ok()?;
        if output.len() > MAX_BYTES {
            return None;
        }
        if !process.wait().await.ok()?.success() {
            return None;
        }
        let picture = ppm(&output)?;
        Some(
            image::DynamicImage::ImageRgba8(picture)
                .thumbnail(256, 144)
                .into_rgba8(),
        )
    })
    .await
    .ok()
    .flatten()
}

async fn show_support() -> bool {
    let output = time::timeout(
        Duration::from_millis(450),
        Command::new("grim").arg("-h").kill_on_drop(true).output(),
    )
    .await;
    matches!(output, Ok(Ok(out)) if [&out.stdout, &out.stderr].iter().any(|b|
        String::from_utf8_lossy(b).lines().any(|l| l.trim_start().starts_with("-T "))))
}

async fn run(
    socket: PathBuf,
    mut wanted: watch::Receiver<Vec<String>>,
    frames: Arc<Mutex<Frames>>,
) {
    if !show_support().await {
        return;
    }
    loop {
        let request = wanted.borrow_and_update().clone();
        if request.is_empty() {
            if wanted.changed().await.is_err() {
                break;
            }
            continue;
        }
        refresh(&socket, &request, &mut wanted, &frames).await;
        tokio::select! {
            _ = time::sleep(Duration::from_millis(650)) => {},
            change = wanted.changed() => { if change.is_err() { break; } },
        }
    }
}

async fn refresh(
    socket: &Path,
    selection: &[String],
    wanted: &mut watch::Receiver<Vec<String>>,
    frames: &Mutex<Frames>,
) {
    let Ok(Ok(clients)) =
        time::timeout(Duration::from_millis(300), hyprctl(socket, "j/clients")).await
    else {
        return;
    };
    let list = exact_capture_ids(&clients);
    {
        let mut state = frames.lock().unwrap_or_else(|e| e.into_inner());
        let existed = state.images.len();
        let Frames { ids, images, .. } = &mut *state;
        images.retain(|addr, _| list.get(addr).is_some_and(|id| ids.get(addr) == Some(id)));
        ids.retain(|addr, id| list.get(addr) == Some(id));
        if existed != state.images.len() {
            state.revision = state.revision.wrapping_add(1);
        }
    }
    let mut todo = tokio::task::JoinSet::new();
    let mut remaining = selection
        .iter()
        .filter_map(|a| list.get(a).map(|id| (a.clone(), id.clone())));
    loop {
        while todo.len() < 2 {
            let Some((addr, id)) = remaining.next() else {
                break;
            };
            todo.spawn(async move {
                let frame = capture(&id).await;
                (addr, id, frame)
            });
        }
        if todo.is_empty() {
            break;
        }
        let done = tokio::select! {
            biased;
            _ = wanted.changed() => { return; },
            completed = todo.join_next() => completed,
        };
        if let Some(Ok((addr, id, Some(image)))) = done
            && wanted.borrow().contains(&addr)
        {
            let mut store = frames.lock().unwrap_or_else(|e| e.into_inner());
            if store.images.get(&addr).is_none_or(|old| **old != image) {
                store.ids.insert(addr.clone(), id);
                store.images.insert(addr, Arc::new(image));
                store.revision = store.revision.wrapping_add(1);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn minimum_compositor_requires_a_stable_release_with_the_capture_fix() {
        for s in ["v0.56.2", "v0.57.0-rc1", "0.57", "unknown", "1.0.0"] {
            assert!(!can_capture(s), "{s}");
        }
        for s in ["v0.57.0", "0.57.2", "0.58.0"] {
            assert!(can_capture(s), "{s}");
        }
    }
    #[test]
    fn capture_only_matches_unique_exact_stable_ids_with_monitors() {
        let json = r#"[
          {"address":"0xaa","stableId":"18000001","mapped":true,"monitor":0},
          {"address":"0xbb","stableId":"18000002","mapped":true,"monitor":1},
          {"address":"0xcc","stableId":"18000003","mapped":true,"monitor":-1},
          {"address":"0xdd","stableId":"18000002","mapped":true,"monitor":2},
          {"address":"0xee","stableId":"18000004","mapped":true,"hidden":true,"monitor":2}
        ]"#;
        assert_eq!(
            exact_capture_ids(json),
            HashMap::from([("aa".into(), "18000001".into())])
        );
    }
    #[test]
    fn decode_small_frames_without_consuming_whitespace_colored_pixels() {
        let png = ppm(b"P6\n1 1\n255\n\x20\x0a\xff").unwrap();
        assert_eq!(png.get_pixel(0, 0).0, [32, 10, 255, 255]);
        assert!(ppm(b"P6\n999999 1\n255\nabc").is_none());
        assert!(ppm(b"P6\n1 1\n255\nab").is_none());
    }
}

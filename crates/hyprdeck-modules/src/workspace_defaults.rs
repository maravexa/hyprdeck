//! Per-workspace layout, split, and new-window defaults. No changes to Hyprland's config files.
use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use hyprdeck_core::ipc::{command, command_socket_path};
use hyprdeck_core::{
    Color, EventSocket, HyprEvent, InputEvent, MouseButton, Pixmap, Point, PopupContent,
    PopupEventResult, Rect, Size, ThemeContext,
};
use serde::{Deserialize, Serialize};

use crate::{render_utils as draw, window_layout as window};

const POLL: Duration = Duration::from_millis(750);
const CALL: Duration = Duration::from_millis(330);
const ROW: f32 = 30.;
const HEIGHT: f32 = 231.;
const MAX_STATE: u64 = 64 * 1024;
const PRESERVE: &str = "dwindle:preserve_split";
const PERMANENT: &str = "dwindle:permanent_direction_override";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Choice {
    #[default]
    Auto,
    Side,
    Stack,
}

const CHOICES: [Choice; 3] = [Choice::Auto, Choice::Side, Choice::Stack];

impl Choice {
    fn label(self) -> &'static str {
        match self {
            Self::Auto => "Automatic tiling",
            Self::Side => "Side by side",
            Self::Stack => "Stacked",
        }
    }

    fn message(self) -> &'static str {
        match self {
            Self::Auto => "preselect none",
            Self::Side => "preselect r",
            Self::Stack => "preselect d",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum NativeLayout {
    Dwindle,
    Master,
    Scrolling,
    Monocle,
}

impl NativeLayout {
    const ALL: [Self; 4] = [Self::Dwindle, Self::Master, Self::Scrolling, Self::Monocle];

    fn key(self) -> &'static str {
        match self {
            Self::Dwindle => "dwindle",
            Self::Master => "master",
            Self::Scrolling => "scrolling",
            Self::Monocle => "monocle",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Dwindle => "Dwindle",
            Self::Master => "Master",
            Self::Scrolling => "Scrolling",
            Self::Monocle => "Monocle",
        }
    }

    fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|item| item.key() == name)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Placement {
    #[default]
    Normal,
    Tile,
    Float,
}

impl Placement {
    const ALL: [Self; 3] = [Self::Normal, Self::Tile, Self::Float];
    fn label(self) -> &'static str {
        match self {
            Self::Normal => "App default",
            Self::Tile => "Tiled",
            Self::Float => "Floating",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct LayoutPreference {
    previous: NativeLayout,
    selected: NativeLayout,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Control {
    Layout(NativeLayout),
    ResetLayout,
    Placement(Placement),
    Split(Choice),
    Window(window::WorkspaceAction),
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
struct Workspace {
    id: i32,
    name: String,
    monitor: String,
    #[serde(rename = "tiledLayout")]
    layout: String,
}

impl Workspace {
    fn ordinary(&self) -> bool {
        self.id != -1 && !self.name.starts_with("special:") && self.name != "special"
    }

    fn supported(&self) -> bool {
        self.ordinary() && self.layout == "dwindle"
    }

    fn native_layout(&self) -> Option<NativeLayout> {
        (self.id > 0 && self.ordinary())
            .then(|| NativeLayout::parse(&self.layout))
            .flatten()
    }

    fn label(&self) -> &str {
        if self.name == "10" { "0" } else { &self.name }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Settings {
    #[serde(default)]
    workspaces: BTreeMap<String, Choice>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    layouts: BTreeMap<String, LayoutPreference>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    placements: BTreeMap<String, Placement>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    baseline: Option<Baseline>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Baseline {
    session: String,
    changed_preserve: bool,
    changed_permanent: bool,
}

fn state_path() -> Option<PathBuf> {
    std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| {
            std::env::var_os("HOME")
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
                .map(|p| p.join(".local/state"))
        })
        .map(|p| p.join("hyprdeck/workspace-defaults.json"))
}

fn read_settings(path: Option<&Path>) -> Settings {
    path.filter(|p| fs::symlink_metadata(p).is_ok_and(|m| m.is_file() && m.len() <= MAX_STATE))
        .and_then(|p| fs::File::open(p).ok())
        .and_then(|f| serde_json::from_reader(f.take(MAX_STATE)).ok())
        .unwrap_or_default()
}

fn write_settings(path: &Path, settings: &Settings) -> io::Result<()> {
    let dir = path
        .parent()
        .ok_or_else(|| io::Error::other("no state directory"))?;
    fs::create_dir_all(dir)?;
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let temporary = dir.join(format!(
        ".workspace-defaults-{}-{stamp}.tmp",
        std::process::id()
    ));
    let mut out = OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(&temporary)?;
    let result = (|| {
        serde_json::to_writer(&mut out, settings)?;
        out.write_all(b"\n")?;
        out.sync_all()?;
        fs::rename(&temporary, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(temporary);
    }
    result
}

#[derive(Clone, Default, PartialEq, Eq)]
struct Snapshot {
    workspace: Option<Workspace>,
    applied: Option<Choice>,
    saved: Option<Choice>,
    layout_managed: bool,
    placement: Placement,
    busy: bool,
    native_flags_suspended: bool,
    error: Option<&'static str>,
}

struct Controller {
    view: Snapshot,
    settings: Settings,
    path: Option<PathBuf>,
    last_check: Option<Instant>,
    worker_running: bool,
    queued: Option<(Workspace, Control)>,
    listener_started: bool,
    listener_ready: bool,
}

fn controller() -> &'static Mutex<Controller> {
    static INSTANCE: OnceLock<Mutex<Controller>> = OnceLock::new();
    INSTANCE.get_or_init(|| {
        let path = state_path();
        Mutex::new(Controller {
            settings: read_settings(path.as_deref()),
            view: Snapshot::default(),
            path,
            last_check: None,
            worker_running: false,
            queued: None,
            listener_started: false,
            listener_ready: false,
        })
    })
}

struct Hyprland {
    socket: PathBuf,
    session: String,
}

type Result<T> = std::result::Result<T, &'static str>;

impl Hyprland {
    fn from_environment() -> Result<Self> {
        Ok(Self {
            socket: command_socket_path().map_err(|_| "Hyprland not available")?,
            session: std::env::var("HYPRLAND_INSTANCE_SIGNATURE")
                .map_err(|_| "Hyprland not available")?,
        })
    }

    async fn request(&self, request: &str) -> Result<String> {
        tokio::time::timeout(CALL, command::hyprctl(&self.socket, request))
            .await
            .map_err(|_| "Hyprland did not respond")?
            .map_err(|_| "Hyprland not available")
    }

    async fn workspace(&self) -> Result<Workspace> {
        // activeworkspace reports the regular workspace even during a
        // scratchpad. Layout messages can go to the active special workspace.
        #[derive(Deserialize)]
        struct Active {
            focused: bool,
            #[serde(rename = "specialWorkspace")]
            special: Special,
        }
        #[derive(Deserialize)]
        struct Special {
            id: i32,
            name: String,
        }
        let monitors: Vec<Active> = serde_json::from_str(&self.request("j/monitors").await?)
            .map_err(|_| "Workspace layout not available")?;
        if let Some(monitor) = monitors.into_iter().find(|m| m.focused)
            && monitor.special.id != 0
        {
            return Ok(Workspace {
                id: monitor.special.id,
                name: monitor.special.name,
                ..Default::default()
            });
        }
        serde_json::from_str(&self.request("j/activeworkspace").await?)
            .map_err(|_| "Workspace layout not available")
    }

    async fn set_layout(&self, workspace: &Workspace, choice: NativeLayout) -> Result<Workspace> {
        if workspace.native_layout().is_none() || self.workspace().await? != *workspace {
            return Err("Workspace changed; try again");
        }
        if workspace.layout == choice.key() {
            return Ok(workspace.clone());
        }
        // Use a distinct, exact-ID selector so our runtime overlay does
        // not replace a user's monitor or persistent workspace rules.
        let id = workspace.id;
        let layout = choice.key();
        let selector = format!("r[{id}-{id}]s[false]");
        let reply = self
            .request(&format!("keyword workspace {selector},layout:{layout}"))
            .await?;
        if reply.contains("non-legacy") {
            let reply = self
                .request(&format!(
                    "eval hl.workspace_rule({{workspace='{selector}',layout='{layout}'}})"
                ))
                .await?;
            if reply.trim() != "ok" {
                return Err("Hyprland rejected workspace layout");
            }
        } else if reply.trim() != "ok" {
            return Err("Hyprland rejected workspace layout");
        }
        let actual = self.workspace().await?;
        if actual.id != id || actual.layout != layout {
            return Err("Workspace layout did not change");
        }
        Ok(actual)
    }

    async fn option(&self, name: &str) -> Result<bool> {
        #[derive(Deserialize)]
        struct Toggle {
            int: i32,
        }
        serde_json::from_str::<Toggle>(&self.request(&format!("j/getoption {name}")).await?)
            .map(|t| t.int != 0)
            .map_err(|_| "Dwindle settings not available")
    }

    async fn set_option(&self, name: &str, value: bool) -> Result<()> {
        let value = i32::from(value);
        let reply = self.request(&format!("keyword {name} {value}")).await?;
        if reply.trim() == "ok" {
            return Ok(());
        }
        if reply.contains("non-legacy") {
            let field = name
                .strip_prefix("dwindle:")
                .ok_or("Unknown Dwindle setting")?;
            let value = value != 0;
            let reply = self
                .request(&format!("eval hl.config({{dwindle={{{field}={value}}}}})"))
                .await?;
            if reply.trim() == "ok" && self.option(name).await? == value {
                return Ok(());
            }
        }
        Err("Hyprland rejected layout settings")
    }

    async fn set_direction(&self, workspace: &Workspace, choice: Choice) -> Result<()> {
        if !workspace.supported() || self.workspace().await? != *workspace {
            return Err("Workspace changed; try again");
        }
        let msg = choice.message();
        let reply = self.request(&format!("dispatch layoutmsg {msg}")).await?;
        if reply.trim() == "ok" {
            return Ok(());
        }
        if reply.contains("shorthand for hl.dispatch") {
            // Guard and apply on the compositor's own thread for Lua sessions.
            let id = workspace.id;
            let reply = self.request(&format!(
                "eval local w=hl.get_active_special_workspace() or hl.get_active_workspace();                 assert(w and w.id=={id} and w.tiled_layout=='dwindle','Workspace changed');                 hl.dispatch(hl.dsp.layout('{msg}'))"
            )).await?;
            if reply.trim() == "ok" {
                return Ok(());
            }
        }
        Err("Hyprland rejected split direction")
    }

    async fn restore(&self, baseline: &Baseline) -> Result<()> {
        if baseline.session == self.session {
            if baseline.changed_permanent && self.option(PERMANENT).await? {
                self.set_option(PERMANENT, false).await?;
            }
            if baseline.changed_preserve && self.option(PRESERVE).await? {
                self.set_option(PRESERVE, false).await?;
            }
        }
        Ok(())
    }

    async fn force(
        &self,
        settings: &mut Settings,
        workspace: &Workspace,
        choice: Choice,
    ) -> Result<()> {
        // Without preserve_split, native Dwindle recalculates an already
        // preselected axis back to its aspect-ratio heuristic immediately.
        let mut new = Baseline {
            session: self.session.clone(),
            changed_preserve: !self.option(PRESERVE).await?,
            changed_permanent: !self.option(PERMANENT).await?,
        };
        let result = async {
            if new.changed_preserve {
                self.set_option(PRESERVE, true).await?;
            }
            if new.changed_permanent {
                self.set_option(PERMANENT, true).await?;
            }
            self.set_direction(workspace, choice).await
        }
        .await;
        if result.is_err() {
            let _ = self.restore(&new).await;
            return result;
        }
        if let Some(old) = &settings.baseline
            && old.session == new.session
        {
            new.changed_preserve |= old.changed_preserve;
            new.changed_permanent |= old.changed_permanent;
        }
        settings.baseline = Some(new);
        Ok(())
    }
}

/// A static match:workspace rule can return "ok" without affecting native
/// Wayland mapping on 0.56.2. Observe the compositor's real map event, read
/// the mapped window back by address, and place that exact window once.
fn start_placement_listener() {
    let Ok(runtime) = tokio::runtime::Handle::try_current() else {
        return;
    };
    let Ok(mut live) = controller().lock() else {
        return;
    };
    if live.listener_started {
        return;
    }
    live.listener_started = true;
    drop(live);
    runtime.spawn(async {
        loop {
            if let Ok(mut socket) = EventSocket::connect().await {
                if let Ok(mut live) = controller().lock() {
                    live.listener_ready = true;
                }
                while let Ok(event) = socket.next_event().await {
                    if let HyprEvent::WindowOpened {
                        address,
                        workspace_name,
                        ..
                    } = event
                    {
                        let placement = controller()
                            .lock()
                            .ok()
                            .and_then(|live| live.settings.placements.get(&workspace_name).copied())
                            .unwrap_or_default();
                        if placement != Placement::Normal
                            && let Err(error) =
                                place_window(&workspace_name, &address, placement).await
                        {
                            tracing::warn!(%error, "Workspace new-window placement not applied");
                        }
                    }
                }
                if let Ok(mut live) = controller().lock() {
                    live.listener_ready = false;
                }
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    });
}

async fn place_window(workspace: &str, address: &str, placement: Placement) -> Result<()> {
    #[derive(Deserialize)]
    struct Client {
        address: String,
        workspace: PlacementWorkspace,
        floating: bool,
        mapped: bool,
    }
    #[derive(Deserialize)]
    struct PlacementWorkspace {
        name: String,
    }
    let address = address.strip_prefix("0x").unwrap_or(address);
    if !window::valid_address(&format!("0x{address}")) {
        return Err("Invalid window address");
    }
    let hypr = Hyprland::from_environment()?;
    let clients: Vec<Client> = serde_json::from_str(&hypr.request("j/clients").await?)
        .map_err(|_| "Could not verify new window")?;
    let Some(target) = clients
        .iter()
        .find(|item| item.address.strip_prefix("0x") == Some(address))
    else {
        return Ok(());
    };
    let float = placement == Placement::Float;
    if !target.mapped || target.workspace.name != workspace || target.floating == float {
        return Ok(());
    }
    let command = if float { "setfloating" } else { "settiled" };
    let reply = hypr
        .request(&format!("dispatch {command} address:0x{address}"))
        .await?;
    if reply.trim() == "ok" {
        return Ok(());
    }
    if reply.contains("shorthand for hl.dispatch") {
        let action = if float { "set" } else { "unset" };
        let reply = hypr
            .request(&format!(
                "dispatch hl.dsp.window.float({{action='{action}',window='address:0x{address}'}})"
            ))
            .await?;
        if reply.trim() == "ok" {
            return Ok(());
        }
    }
    Err("Hyprland rejected new-window placement")
}

pub(crate) fn refresh() {
    start_placement_listener();
    schedule(None);
}

fn schedule(request: Option<(Workspace, Control)>) {
    let Ok(runtime) = tokio::runtime::Handle::try_current() else {
        return;
    };
    let Ok(mut live) = controller().lock() else {
        return;
    };
    if live.worker_running {
        if request.is_some() && !live.view.busy {
            live.queued = request;
            live.view.busy = true;
        }
        return;
    }
    if request.is_none() && live.last_check.is_some_and(|at| at.elapsed() < POLL) {
        return;
    }

    // Routine discovery is not an in-progress user action.
    let explicit = request.is_some();
    if explicit {
        live.view.error = None;
        live.view.busy = true;
    }
    live.last_check = Some(Instant::now());
    live.worker_running = true;
    let (previous, settings, path, listener_ready) = (
        live.view.clone(),
        live.settings.clone(),
        live.path.clone(),
        live.listener_ready,
    );
    drop(live);
    runtime.spawn(async move {
        let mut view = previous.clone();
        let mut updated = settings.clone();
        let result = async {
            let ws = async { Hyprland::from_environment()?.workspace().await }.await;
            let mut ws = ws.inspect_err(|_| {
                view.workspace = None;
                view.applied = None;
                view.saved = None;
            })?;
            let hypr = Hyprland::from_environment()?;
            if let Some((expected, _)) = &request
                && expected != &ws
            {
                return Err("Workspace changed; try again");
            }
            view.workspace = Some(ws.clone());
            view.layout_managed = settings.layouts.contains_key(&ws.name);
            view.placement = settings
                .placements
                .get(&ws.name)
                .copied()
                .unwrap_or_default();
            let path = path.as_deref();
            let explicit_layout = request.as_ref().and_then(|(_, control)| match *control {
                Control::Layout(layout) => Some(Some(layout)),
                Control::ResetLayout => Some(None),
                _ => None,
            });
            if let Some(wanted) = explicit_layout {
                let path = path.ok_or("Workspace state directory unavailable")?;
                let current = ws
                    .native_layout()
                    .ok_or("Workspace layout cannot be changed here")?;
                let previous = settings
                    .layouts
                    .get(&ws.name)
                    .map_or(current, |rule| rule.previous);
                let desired = wanted.unwrap_or(previous);
                ws = hypr.set_layout(&ws, desired).await?;
                if wanted.is_none() || previous == desired {
                    updated.layouts.remove(&ws.name);
                } else {
                    updated.layouts.insert(
                        ws.name.clone(),
                        LayoutPreference {
                            previous,
                            selected: desired,
                        },
                    );
                }
                if write_settings(path, &updated).is_err() {
                    let _ = hypr.set_layout(&ws, current).await;
                    updated = settings.clone();
                    return Err("Could not save workspace layout");
                }
                view.layout_managed = updated.layouts.contains_key(&ws.name);
            } else if request.is_none()
                && let Some(saved_layout) = settings.layouts.get(&ws.name)
                && ws.layout != saved_layout.selected.key()
            {
                ws = hypr.set_layout(&ws, saved_layout.selected).await?;
            }
            if let Some((_, Control::Placement(placement))) = request.as_ref() {
                if !ws.ordinary() || !listener_ready {
                    return Err("Window placement is not available");
                }
                let path = path.ok_or("Workspace state directory unavailable")?;
                if *placement == Placement::Normal {
                    updated.placements.remove(&ws.name);
                } else {
                    updated.placements.insert(ws.name.clone(), *placement);
                }
                if write_settings(path, &updated).is_err() {
                    updated = settings.clone();
                    return Err("Could not save window placement");
                }
                view.placement = *placement;
            }

            let entered = previous.workspace.as_ref() != Some(&ws) || explicit_layout.is_some();
            view.workspace = Some(ws.clone());
            view.saved = settings.workspaces.get(&ws.name).copied();
            if entered {
                view.applied = None;
                view.error = None;
            }
            if !ws.supported() {
                if !view.native_flags_suspended
                    && let Some(baseline) = &settings.baseline
                {
                    hypr.restore(baseline).await?;
                    view.native_flags_suspended = true;
                }
                return if matches!(request, Some((_, Control::Split(_)))) {
                    Err("Dwindle workspace required")
                } else {
                    Ok(())
                };
            }

            if let Some((_, Control::Split(choice))) = request {
                let path = path.ok_or("Workspace state directory unavailable")?;
                if choice == Choice::Auto {
                    updated.workspaces.remove(&ws.name);
                    hypr.set_direction(&ws, Choice::Auto).await?;
                    if let Some(baseline) = &updated.baseline {
                        hypr.restore(baseline).await?;
                    }
                    if updated.workspaces.is_empty() {
                        updated.baseline = None;
                    }
                    view.native_flags_suspended = true;
                } else {
                    updated.workspaces.insert(ws.name.clone(), choice);
                    hypr.force(&mut updated, &ws, choice).await?;
                    view.native_flags_suspended = false;
                }
                if write_settings(path, &updated).is_err() {
                    // A failed write must not leave the UI claiming a saved choice.
                    if let Some(saved) = settings.workspaces.get(&ws.name) {
                        let mut rollback = settings.clone();
                        let _ = hypr.force(&mut rollback, &ws, *saved).await;
                        view.native_flags_suspended = false;
                    } else {
                        let _ = hypr.set_direction(&ws, Choice::Auto).await;
                        if let Some(baseline) = &updated.baseline {
                            let _ = hypr.restore(baseline).await;
                        }
                        view.native_flags_suspended = true;
                    }
                    updated = settings.clone();
                    return Err("Could not save workspace default");
                }
                view.saved = (choice != Choice::Auto).then_some(choice);
                view.applied = Some(choice);
            } else if let Some(choice) = view.saved {
                // Config reloads may reset options without changing workspace.
                // Don't issue repeated mutating IPC when the setting is live.
                if !entered
                    && view.applied == Some(choice)
                    && hypr.option(PRESERVE).await?
                    && hypr.option(PERMANENT).await?
                {
                    return Ok(());
                }
                hypr.force(&mut updated, &ws, choice).await?;
                if updated != settings
                    && let Some(path) = path
                {
                    let _ = write_settings(path, &updated);
                }
                view.applied = Some(choice);
                view.native_flags_suspended = false;
            } else if !view.native_flags_suspended
                && let Some(baseline) = &settings.baseline
            {
                // Dwindle's persistence flags are compositor-wide; keep
                // their previous values in unmanaged/automatic workspaces,
                // including for the bottom bar's ordinary next split.
                hypr.restore(baseline).await?;
                view.native_flags_suspended = true;
            }
            Ok(())
        }
        .await;
        if let Err(error) = result {
            view.error = Some(error);
        } else if !explicit && view.applied.is_some() {
            view.error = None;
        }
        view.busy = false;
        let queued = if let Ok(mut live) = controller().lock() {
            live.view = view;
            live.settings = updated;
            live.last_check = Some(Instant::now());
            live.worker_running = false;
            live.queued.take()
        } else {
            None
        };
        if queued.is_some() {
            schedule(queued);
        }
    });
}

pub(crate) fn heading() -> (String, String) {
    let Ok(live) = controller().lock() else {
        return ("Workspace".into(), "Unavailable".into());
    };
    let Some(ws) = &live.view.workspace else {
        return ("Workspace".into(), String::new());
    };
    let title = format!("Workspace :: {}", ws.label());
    let summary = if live.view.placement != Placement::Normal {
        live.view.placement.label()
    } else if ws.supported() {
        live.view
            .applied
            .or(live.view.saved)
            .unwrap_or_default()
            .label()
    } else {
        NativeLayout::parse(&ws.layout).map_or("Unavailable", NativeLayout::label)
    };
    (title, summary.into())
}

pub(crate) struct WorkspaceDefaults {
    snapshot: Snapshot,
    hover: Option<Control>,
    focused: window::FocusedControls,
}

impl WorkspaceDefaults {
    pub(crate) fn new() -> Self {
        refresh();
        let mut focused = window::FocusedControls::default();
        focused.update();
        Self {
            snapshot: controller()
                .lock()
                .map(|s| s.view.clone())
                .unwrap_or_default(),
            hover: None,
            focused,
        }
    }
}

struct Cell {
    id: Control,
    rect: Rect,
    label: &'static str,
    enabled: bool,
    selected: bool,
}

impl WorkspaceDefaults {
    fn controls(&self, bounds: Rect) -> Vec<Cell> {
        let snap = &self.snapshot;
        let ws = snap.workspace.as_ref();
        let editable = !snap.busy && ws.is_some_and(Workspace::ordinary);
        let native = ws.and_then(Workspace::native_layout);
        let split_allowed =
            editable && ws.is_some_and(Workspace::supported) && snap.placement != Placement::Float;
        let active_split = snap
            .applied
            .or(snap.saved.is_none().then_some(Choice::Auto));
        let active_window = ws.is_some_and(|ws| self.focused.ready(ws.id, &ws.monitor));
        let cell = |index: usize, count: usize, y: f32| {
            let gap = 6.;
            let width = ((bounds.width - 14. - gap * (count - 1) as f32) / count as f32).max(1.);
            Rect::new(
                bounds.x + 7. + index as f32 * (width + gap),
                bounds.y + y,
                width,
                ROW,
            )
        };
        let mut cells = Vec::with_capacity(15);
        for (i, layout) in NativeLayout::ALL.into_iter().enumerate() {
            cells.push(Cell {
                id: Control::Layout(layout),
                rect: cell(i, 4, 21.),
                label: layout.label(),
                enabled: editable && native.is_some(),
                selected: native == Some(layout),
            });
        }
        if snap.layout_managed {
            cells.push(Cell {
                id: Control::ResetLayout,
                rect: Rect::new(bounds.x + bounds.width - 111., bounds.y + 1., 104., 18.),
                label: "Restore previous",
                enabled: editable && native.is_some(),
                selected: false,
            });
        }
        for (i, placement) in Placement::ALL.into_iter().enumerate() {
            cells.push(Cell {
                id: Control::Placement(placement),
                rect: cell(i, 3, 76.),
                label: placement.label(),
                enabled: editable,
                selected: snap.placement == placement,
            });
        }
        for (i, split) in CHOICES.into_iter().enumerate() {
            cells.push(Cell {
                id: Control::Split(split),
                rect: cell(i, 3, 112.),
                label: match split {
                    Choice::Auto => "Auto split",
                    Choice::Side => "Side by side",
                    Choice::Stack => "Stacked",
                },
                enabled: split_allowed,
                selected: active_split == Some(split),
            });
        }
        for (i, action) in window::WorkspaceAction::ALL.into_iter().enumerate() {
            let (label, selected) = self.focused.presentation(action);
            cells.push(Cell {
                id: Control::Window(action),
                rect: cell(i, 4, 172.),
                label,
                enabled: active_window,
                selected,
            });
        }
        cells
    }
}

pub(crate) fn draw_icon(canvas: &mut Pixmap, bounds: Rect, color: Color) {
    glyph(canvas, bounds, Choice::Auto, color);
}

fn glyph(canvas: &mut Pixmap, bounds: Rect, choice: Choice, color: Color) {
    let s = bounds.width.min(bounds.height);
    let x = bounds.x + (bounds.width - s) / 2.;
    let y = bounds.y + (bounds.height - s) / 2. + s * 0.13;
    let h = s * 0.74;
    let line = (s * 0.085).max(1.);
    draw::stroke_rounded_rect(canvas, Rect::new(x, y, s, h), color, 1.2, line);
    match choice {
        Choice::Side => draw::fill_rect(
            canvas,
            Rect::new(x + s * 0.5 - line / 2., y, line, h),
            color,
        ),
        Choice::Stack => draw::fill_rect(
            canvas,
            Rect::new(x, y + h * 0.5 - line / 2., s, line),
            color,
        ),
        Choice::Auto => {
            draw::fill_rect(
                canvas,
                Rect::new(x + s * 0.46 - line / 2., y, line, h),
                color,
            );
            draw::fill_rect(
                canvas,
                Rect::new(x + s * 0.46, y + h * 0.5 - line / 2., s * 0.54, line),
                color,
            );
        }
    }
}

impl PopupContent for WorkspaceDefaults {
    fn desired_size(&self, _: &ThemeContext) -> Size {
        Size::new(340., HEIGHT)
    }

    fn presentation_scale(&self) -> f32 {
        1.
    }

    fn render(&self, canvas: &mut Pixmap, theme: &ThemeContext, bounds: Rect) {
        let c = &theme.colors.drawer;
        let font = &theme.fonts.family;
        let x = bounds.x + 8.;
        let y = bounds.y;
        let area = (bounds.width - 16.).max(1.);
        for (label, top) in [
            ("Workspace layout", 1.),
            ("New-window defaults", 56.),
            ("Focused window", 150.),
        ] {
            draw::draw_text(
                canvas,
                label,
                Rect::new(x, y + top, area - 110., 20.),
                font,
                13.,
                c.accent,
            );
        }
        for cell in self.controls(bounds) {
            if cell.enabled && self.hover == Some(cell.id) {
                hyprdeck_core::render::paint_hover(canvas, cell.rect, c.accent, 6.);
            } else if cell.enabled {
                draw::fill_rounded_rect(canvas, cell.rect, draw::dim_color(c.accent, 0.11), 6.);
            }
            if cell.selected && cell.enabled {
                draw::stroke_rounded_rect(canvas, cell.rect, c.accent, 6., 1.);
            }
            let ink = if !cell.enabled {
                c.muted
            } else if cell.selected {
                c.accent
            } else {
                c.foreground
            };
            draw::draw_text_centered(canvas, cell.label, cell.rect, font, 12., ink);
        }
        let note = self.snapshot.error.unwrap_or_else(|| {
            if self.snapshot.busy {
                "Applying…"
            } else if self.snapshot.placement == Placement::Float {
                "New windows float; split options are paused."
            } else if self
                .snapshot
                .workspace
                .as_ref()
                .is_some_and(Workspace::supported)
            {
                "New window splits only · saved per workspace"
            } else {
                "Split defaults are only available for Dwindle."
            }
        });
        draw::draw_text_ellipsis(
            canvas,
            note,
            Rect::new(x, y + 206., area, 22.),
            font,
            11.,
            c.muted,
        );
    }

    fn handle_event(&mut self, event: &InputEvent, bounds: Rect) -> PopupEventResult {
        let controls = self.controls(bounds);
        let hit = |x, y| {
            controls
                .iter()
                .find(|cell| cell.enabled && cell.rect.contains(Point::new(x, y)))
                .map(|cell| cell.id)
        };
        let chosen = match *event {
            InputEvent::MouseMove { x, y } => {
                let next = hit(x, y);
                return if std::mem::replace(&mut self.hover, next) != next {
                    PopupEventResult::Handled
                } else {
                    PopupEventResult::Ignored
                };
            }
            InputEvent::MouseRelease {
                x,
                y,
                button: MouseButton::Left,
            } => hit(x, y),
            InputEvent::KeyPress {
                key: 0xff51..=0xff54,
                ..
            } => {
                let enabled: Vec<_> = controls
                    .iter()
                    .filter(|cell| cell.enabled)
                    .map(|cell| cell.id)
                    .collect();
                if enabled.is_empty() {
                    return PopupEventResult::Ignored;
                }
                let backward = matches!(
                    *event,
                    InputEvent::KeyPress {
                        key: 0xff52 | 0xff51,
                        ..
                    }
                );
                let start = self
                    .hover
                    .and_then(|id| enabled.iter().position(|item| *item == id));
                let i = start.map_or_else(
                    || if backward { enabled.len() - 1 } else { 0 },
                    |i| (i + if backward { enabled.len() - 1 } else { 1 }) % enabled.len(),
                );
                self.hover = Some(enabled[i]);
                return PopupEventResult::Handled;
            }
            InputEvent::KeyPress {
                key: 0xff0d | 0x20, ..
            } => self
                .hover
                .filter(|id| controls.iter().any(|cell| cell.enabled && cell.id == *id)),
            _ => None,
        };
        if let Some(control) = chosen
            && let Some(workspace) = &self.snapshot.workspace
        {
            if let Control::Window(action) = control {
                self.focused.act(action);
            } else {
                schedule(Some((workspace.clone(), control)));
            }
            PopupEventResult::Handled
        } else {
            PopupEventResult::Ignored
        }
    }

    fn update(&mut self) -> bool {
        refresh();
        let focused = self.focused.update();
        let next = controller()
            .lock()
            .map(|s| s.view.clone())
            .unwrap_or_default();
        if self.snapshot == next {
            return focused;
        }
        self.snapshot = next;
        true
    }

    fn pointer_left(&mut self) -> bool {
        self.hover.take().is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn choice_commands_are_explicit_and_auto_has_a_real_reset() {
        assert_eq!(Choice::Auto.message(), "preselect none");
        assert_eq!(Choice::Side.message(), "preselect r");
        assert_eq!(Choice::Stack.message(), "preselect d");
    }

    #[test]
    fn persisted_defaults_are_keyed_by_workspace_without_touching_defaults() {
        let mut settings = Settings::default();
        assert!(settings.workspaces.is_empty());
        settings.workspaces.insert("10".into(), Choice::Side);
        settings.workspaces.insert("studio".into(), Choice::Stack);
        let encoded = serde_json::to_string(&settings).unwrap();
        assert_eq!(
            serde_json::from_str::<Settings>(&encoded).unwrap(),
            settings
        );
        assert!(!settings.workspaces.contains_key("2"));
    }

    #[test]
    fn other_layouts_and_special_workspaces_are_not_retargeted() {
        let mut ws = Workspace {
            id: 10,
            name: "10".into(),
            monitor: "TEST".into(),
            layout: "dwindle".into(),
        };
        assert!(ws.supported());
        assert_eq!(ws.label(), "0");
        ws.layout = "master".into();
        assert!(!ws.supported());
        ws.layout = "dwindle".into();
        ws.name = "special:fixture".into();
        assert!(!ws.supported());
    }
}

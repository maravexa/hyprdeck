//! Desktop tray indicators plus explicitly pinned persistent apps.
use std::collections::{HashMap, HashSet};
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use hyprdeck_core::{
    Action, ConfigField, ConfigFieldType, EventResult, InputEvent, ModuleConfigSchema, MouseButton,
    PanelModule, Pixmap, Point, PopupContent, Rect, Size, ThemeContext, UpdateContext, WindowInfo,
};
use serde::Deserialize;

use crate::{icon_utils, render_utils as draw};

#[path = "daemon_drawer.rs"]
mod drawer;
use crate::status_tray as tray;

pub(crate) const ID: &str = "daemon_bar";
const DEFAULT_APPS: &str = "chatgpt";
const MAX_APPS: usize = 4;

#[derive(Deserialize)]
#[serde(default)]
pub(crate) struct DaemonBarConfig {
    /// Comma-separated desktop window classes, also used as process names.
    pub(super) apps: String,
}

impl Default for DaemonBarConfig {
    fn default() -> Self {
        Self {
            apps: DEFAULT_APPS.into(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
enum Status {
    #[default]
    Stopped,
    Background,
    Window {
        address: String,
        focused: bool,
    },
}

#[derive(Clone, Default, Debug, PartialEq, Eq)]
struct App {
    tray: Option<tray::Item>,
    class: String,
    name: String,
    icon: Option<Arc<image::RgbaImage>>,
    status: Status,
}

#[derive(Clone, Default, Debug, PartialEq, Eq)]
struct Details {
    status: Status,
    process: Option<ProcessGroup>,
    windows: usize,
    workspaces: Vec<String>,
    targets: Vec<WorkspaceTarget>,
    app: App,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct WorkspaceTarget {
    id: i32,
    label: String,
    address: String,
    focused: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ProcessGroup {
    pid: u32,
    name: String,
    start_ticks: u64,
    count: usize,
}

type DrawerSnapshot = Arc<Mutex<Vec<Details>>>;

pub(crate) struct DaemonBar {
    apps: Vec<App>,
    pins: Vec<App>,
    observed_tray: Vec<tray::Item>,
    hovered: Option<usize>,
    drawer: DrawerSnapshot,
}

impl Default for DaemonBar {
    fn default() -> Self {
        Self::new(DaemonBarConfig::default())
    }
}

fn valid_app(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 96
        && name.as_bytes()[0].is_ascii_alphanumeric()
        && name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-' | b'_'))
}

pub(super) fn app_classes(csv: &str) -> Vec<String> {
    let mut seen = HashSet::new();
    csv.split(',')
        .map(str::trim)
        .filter(|name| valid_app(name))
        .map(str::to_ascii_lowercase)
        .filter(|name| seen.insert(name.clone()))
        .take(MAX_APPS)
        .collect()
}

fn valid_address(address: &str) -> Option<&str> {
    let hex = address.trim_start_matches("0x");
    (!hex.is_empty()
        && hex.len() <= 16
        && hex.bytes().all(|b| b.is_ascii_hexdigit())
        && hex.bytes().any(|b| b != b'0'))
    .then_some(hex)
}

fn status(class: &str, windows: &[WindowInfo], active_workspace: i32, background: bool) -> Status {
    let candidate = windows
        .iter()
        .filter(|w| !class.is_empty() && w.class.eq_ignore_ascii_case(class))
        .filter_map(|w| Some((w, valid_address(&w.address)?)))
        // Prefer a currently focused instance, then one on the local workspace.
        .max_by_key(|(w, _)| (w.is_focused, w.workspace_id == active_workspace));
    if let Some((window, address)) = candidate {
        Status::Window {
            address: address.into(),
            focused: window.is_focused,
        }
    } else if background {
        Status::Background
    } else {
        Status::Stopped
    }
}

#[derive(Default)]
struct ProcessCache {
    observed: Option<Instant>,
    groups: HashMap<String, ProcessGroup>,
}

/// /proc stat fields 2 (comm), 3 (state), and 22 (start since boot).
/// Split after the last ')': a comm may itself contain a closing parenthesis.
fn read_stat(stat: &str) -> Option<(&str, u64)> {
    let (_, rest) = stat.split_once(" (")?;
    let (name, fields) = rest.rsplit_once(") ")?;
    let mut fields = fields.split_ascii_whitespace();
    if matches!(fields.next()?, "Z" | "X" | "x") {
        return None;
    }
    Some((name, fields.nth(18)?.parse().ok()?))
}

fn process_groups(proc_root: &Path, uid: u32) -> HashMap<String, ProcessGroup> {
    let Ok(entries) = proc_root.read_dir() else {
        return HashMap::new();
    };
    let mut groups = HashMap::new();
    for entry in entries.flatten() {
        let filename = entry.file_name();
        let Some(pid) = filename.to_str().and_then(|s| s.parse::<u32>().ok()) else {
            continue;
        };
        if !entry.metadata().is_ok_and(|meta| meta.uid() == uid) {
            continue;
        }
        let Ok(stat) = std::fs::read_to_string(entry.path().join("stat")) else {
            continue;
        };
        let Some((name, start_ticks)) = read_stat(&stat) else {
            continue;
        };
        let class = name.to_ascii_lowercase();
        if !valid_app(&class) {
            continue;
        }
        let group = groups.entry(class).or_insert_with(|| ProcessGroup {
            pid,
            name: name.into(),
            start_ticks,
            count: 0,
        });
        group.count += 1;
        if (start_ticks, pid) < (group.start_ticks, group.pid) {
            group.pid = pid;
            group.name = name.into();
            group.start_ticks = start_ticks;
        }
    }
    groups
}

fn with_process_groups<T>(f: impl FnOnce(&HashMap<String, ProcessGroup>) -> T) -> T {
    static CACHE: OnceLock<Mutex<ProcessCache>> = OnceLock::new();
    let mut cache = CACHE
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let now = Instant::now();
    if cache
        .observed
        .is_none_or(|last| now.duration_since(last) >= Duration::from_secs(5))
    {
        cache.groups = std::fs::metadata("/proc/self")
            .map(|meta| process_groups(Path::new("/proc"), meta.uid()))
            .unwrap_or_default();
        cache.observed = Some(now);
    }
    f(&cache.groups)
}

impl DaemonBar {
    pub(crate) fn new(config: DaemonBarConfig) -> Self {
        let apps = app_classes(&config.apps)
            .into_iter()
            .map(|class| App {
                tray: None,
                icon: icon_utils::load_window_icon(&class, 72).map(Arc::new),
                name: icon_utils::window_app_name(&class)
                    .unwrap_or(&class)
                    .to_owned(),
                class,
                status: Status::Stopped,
            })
            .collect::<Vec<_>>();
        let drawer = Arc::new(Mutex::new(vec![Details::default(); apps.len()]));
        Self {
            pins: apps.clone(),
            apps,
            drawer,
            observed_tray: Vec::new(),
            hovered: None,
        }
    }

    fn refresh_tray(&mut self, mut items: Vec<tray::Item>) -> bool {
        items.sort_by_cached_key(|item| {
            (
                item.title.to_lowercase(),
                item.id.to_lowercase(),
                item.key(),
            )
        });
        if items == self.observed_tray {
            return false;
        }
        self.apps.clone_from(&self.pins);
        for item in &items {
            let matches_pin = |pin: &&mut App| {
                pin.tray.is_none()
                    && (pin.class.eq_ignore_ascii_case(&item.id)
                        || (pin.class.eq_ignore_ascii_case(&item.comm)
                            && (pin.class.eq_ignore_ascii_case(&item.title) || item.id.is_empty())))
            };
            if let Some(pin) = self.apps.iter_mut().find(matches_pin) {
                pin.tray = Some(item.clone());
                continue;
            }
            let title = if item.title.is_empty() {
                &item.id
            } else {
                &item.title
            };
            let class = if valid_app(&item.id) {
                item.id.to_ascii_lowercase()
            } else {
                String::new()
            };
            let name = icon_utils::window_app_name(&class)
                .filter(|_| !class.is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| {
                    if !title.is_empty() {
                        title.clone()
                    } else if !item.comm.is_empty() {
                        item.comm.clone()
                    } else {
                        "Tray app".into()
                    }
                });
            let icon = if valid_app(&item.icon) {
                icon_utils::load_window_icon(&item.icon, 72).map(Arc::new)
            } else {
                None
            };
            self.apps.push(App {
                icon: icon
                    .or_else(|| item.pixels.clone())
                    .or_else(|| icon_utils::load_window_icon(&class, 72).map(Arc::new)),
                name,
                class,
                tray: Some(item.clone()),
                status: Status::Background,
            });
        }
        self.observed_tray = items;
        true
    }

    fn divider_width(height: f32) -> f32 {
        draw::status_divider_width(height)
    }

    fn cells(bounds: Rect) -> impl Iterator<Item = Rect> {
        let first = bounds.x + Self::divider_width(bounds.height);
        let height = bounds.height;
        let end = bounds.x + bounds.width;
        (0..MAX_APPS)
            .map(move |i| Rect::new(first + height * i as f32, bounds.y, height, height))
            .take_while(move |cell| cell.x + height <= end + 0.01)
    }
}

impl PanelModule for DaemonBar {
    fn prefers_natural_side_width(&self) -> bool {
        true
    }

    fn id(&self) -> &str {
        ID
    }

    fn desired_size(&self, theme: &ThemeContext) -> Size {
        let side = theme.icon_slot_size;
        let width = if self.apps.is_empty() {
            0.
        } else {
            Self::divider_width(side) + side * self.apps.len().min(MAX_APPS) as f32
        };
        Size::new(width, side)
    }

    fn update(&mut self, ctx: &UpdateContext<'_>) -> bool {
        let mut changed = self.refresh_tray(tray::snapshot());
        let native = ctx.hypr_state;
        let workspace = native
            .monitors
            .iter()
            .find(|m| m.name == ctx.output_name)
            .map_or(native.active_workspace, |m| m.active_workspace);
        let next = with_process_groups(|groups| {
            self.apps
                .iter_mut()
                .map(|app| {
                    let class = if native
                        .windows
                        .iter()
                        .any(|w| w.class.eq_ignore_ascii_case(&app.class))
                    {
                        app.class.as_str()
                    } else {
                        app.tray
                            .as_ref()
                            .filter(|t| {
                                valid_app(&t.comm)
                                    && (t.title.eq_ignore_ascii_case(&t.comm)
                                        || t.id.eq_ignore_ascii_case(&t.comm))
                            })
                            .map_or(app.class.as_str(), |t| t.comm.as_str())
                    };
                    let process_name = app
                        .tray
                        .as_ref()
                        .filter(|t| valid_app(&t.comm))
                        .map_or(class, |t| t.comm.as_str());
                    let process = groups.get(&process_name.to_ascii_lowercase()).cloned();
                    let next = status(
                        class,
                        &native.windows,
                        workspace,
                        process.is_some() || app.tray.is_some(),
                    );
                    changed |= app.status != next;
                    app.status = next.clone();
                    let windows: Vec<_> = native
                        .windows
                        .iter()
                        .filter(|w| !class.is_empty() && w.class.eq_ignore_ascii_case(class))
                        .collect();
                    let mut group: Vec<_> = windows.iter().map(|w| w.workspace_id).collect();
                    group.sort_unstable_by_key(|&id| (id != 10, id));
                    group.dedup();
                    let label = |id: i32| match native.workspaces.iter().find(|w| w.id == id) {
                        Some(w) if w.name != id.to_string() => w.name.clone(),
                        _ if id == 10 => "0".into(),
                        _ => id.to_string(),
                    };
                    let workspaces = group.iter().copied().map(label).collect();
                    let targets = group
                        .into_iter()
                        .filter_map(|id| {
                            let (window, address) = windows
                                .iter()
                                .filter(|w| w.workspace_id == id)
                                .filter_map(|w| Some((*w, valid_address(&w.address)?)))
                                .max_by_key(|(w, _)| w.is_focused)?;
                            Some(WorkspaceTarget {
                                id,
                                label: label(id),
                                address: address.into(),
                                focused: window.is_focused,
                            })
                        })
                        .collect();
                    Details {
                        status: next,
                        process,
                        windows: windows.len(),
                        workspaces,
                        targets,
                        app: app.clone(),
                    }
                })
                .collect()
        });
        *self.drawer.lock().unwrap_or_else(|e| e.into_inner()) = next;
        changed
    }

    fn render(&self, canvas: &mut Pixmap, theme: &ThemeContext, bounds: Rect) {
        if self.apps.is_empty() || bounds.width < Self::divider_width(bounds.height) {
            return;
        }
        draw::paint_status_divider(canvas, theme, bounds);
        let accent = theme.colors.drawer.emphasis;
        for (i, (app, cell)) in self.apps.iter().zip(Self::cells(bounds)).enumerate() {
            if self.hovered == Some(i) {
                let hit = Rect::new(cell.x + 1., cell.y + 1., cell.width - 2., cell.height - 2.);
                hyprdeck_core::render::paint_hover(canvas, hit, theme.colors.drawer.accent, 6.);
            }
            let glyph = draw::top_bar_glyph(cell, theme);
            let opacity = match app.status {
                Status::Stopped => 0.43,
                _ => 1.,
            };
            if let Some(icon) = &app.icon {
                let (width, height) = icon.dimensions();
                let scale =
                    (glyph.width / width.max(1) as f32).min(glyph.height / height.max(1) as f32);
                let (w, h) = (width as f32 * scale, height as f32 * scale);
                let center = glyph.center();
                draw::draw_image(
                    canvas,
                    icon,
                    Rect::new(center.x - w / 2., center.y - h / 2., w, h),
                    opacity,
                );
            } else {
                let mut foreground = theme.colors.foreground;
                foreground[3] = (foreground[3] as f32 * opacity).round() as u8;
                let first = app.name.chars().next().unwrap_or('?').to_ascii_uppercase();
                draw::draw_text_centered_bold(
                    canvas,
                    &first.to_string(),
                    cell,
                    &theme.fonts.family,
                    draw::top_bar_readout_size(theme),
                    foreground,
                );
            }
            match app.status {
                Status::Stopped => {}
                Status::Background => {
                    let point = Point::new(glyph.x + glyph.width, glyph.y + glyph.height);
                    draw::fill_circle(canvas, point, 2.25, accent);
                    draw::fill_circle(canvas, point, 1.1, theme.colors.background);
                }
                Status::Window { focused, .. } => {
                    let point = Point::new(glyph.x + glyph.width, glyph.y + glyph.height);
                    draw::fill_circle(canvas, point, if focused { 2.9 } else { 2.25 }, accent);
                }
            }
        }
    }

    fn handle_event(&mut self, event: &InputEvent, bounds: Rect) -> EventResult {
        if let InputEvent::MouseMove { x, y } = *event {
            let point = Point::new(x, y);
            let hovered = Self::cells(bounds)
                .take(self.apps.len())
                .position(|cell| cell.contains(point));
            return if std::mem::replace(&mut self.hovered, hovered) != hovered {
                EventResult::Handled
            } else {
                EventResult::Ignored
            };
        }
        let InputEvent::MousePress {
            x,
            y,
            button: MouseButton::Right,
        } = *event
        else {
            return EventResult::Ignored;
        };
        let target = self
            .apps
            .iter()
            .zip(Self::cells(bounds))
            .find(|(_, cell)| cell.contains(Point::new(x, y)));
        let Some((app, _)) = target else {
            return EventResult::Ignored;
        };
        match &app.status {
            Status::Window { address, .. } => EventResult::Action(Action::HyprDispatch {
                dispatch: format!("focuswindow address:0x{address}"),
            }),
            _ => EventResult::Ignored,
        }
    }

    fn paints_own_hover(&self) -> bool {
        true
    }

    fn pointer_left(&mut self) -> bool {
        self.hovered.take().is_some()
    }

    fn popup_button(&self) -> MouseButton {
        MouseButton::Left
    }

    fn popup_accepts_point(&self, point: Point, bounds: Rect) -> bool {
        Self::cells(bounds)
            .take(self.apps.len())
            .any(|cell| cell.contains(point))
    }

    fn has_popup(&self) -> bool {
        !self.apps.is_empty()
    }

    fn popup_content(&self) -> Option<Box<dyn PopupContent>> {
        Some(Box::new(drawer::DaemonDrawer::new(
            &self.apps,
            self.drawer.clone(),
        )))
    }

    fn popup_group(&self) -> Option<&str> {
        Some(crate::workspace_drawer::APPS_GROUP)
    }

    fn popup_can_retarget(&self) -> bool {
        true
    }

    fn grouped_popup_content(
        &self,
        siblings: &[Box<dyn PanelModule>],
    ) -> Option<Box<dyn PopupContent>> {
        siblings
            .iter()
            .find(|module| module.id() == crate::workspace_drawer::ID)
            .and_then(|module| module.popup_content())
            .or_else(|| self.popup_content())
    }

    fn config_schema(&self) -> ModuleConfigSchema {
        ModuleConfigSchema {
            module_id: ID.into(),
            fields: vec![ConfigField {
                key: "apps".into(),
                label: "Desktop apps".into(),
                description: "Optional pinned desktop apps (up to four). Registered tray apps are discovered automatically. Left-click for details; right-click to focus the app’s workspace.".into(),
                field_type: ConfigFieldType::Text { default: DEFAULT_APPS.into() },
            }],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn window(class: &str, address: &str, workspace_id: i32, is_focused: bool) -> WindowInfo {
        WindowInfo {
            class: class.into(),
            address: address.into(),
            title: String::new(),
            workspace_id,
            is_focused,
            is_urgent: false,
            is_fullscreen: false,
        }
    }

    #[test]
    fn exact_class_matching_and_local_workspace_preference() {
        let decoy = window("ChatGPT-helper", "15", 1, true);
        assert_eq!(
            status("chatgpt", std::slice::from_ref(&decoy), 1, true),
            Status::Background
        );
        assert_eq!(status("chatgpt", &[], 1, false), Status::Stopped);
        let mut windows = vec![
            decoy,
            window("Chatgpt", "0xa1", 1, false),
            window("CHATGPT", "b2", 2, false),
        ];
        assert_eq!(
            status("chatgpt", &windows, 1, false),
            Status::Window {
                address: "a1".into(),
                focused: false
            }
        );
        windows[2].is_focused = true;
        assert_eq!(
            status("chatgpt", &windows, 1, false),
            Status::Window {
                address: "b2".into(),
                focused: true
            }
        );
        assert_eq!(
            status(
                "chatgpt",
                &[window("Chatgpt", "aa;exec", 1, true)],
                1,
                false
            ),
            Status::Stopped
        );
    }

    #[test]
    fn only_clicking_a_live_app_produces_focus_action() {
        let mut module = DaemonBar {
            apps: vec![App {
                tray: None,
                class: "chatgpt".into(),
                name: "ChatGPT".into(),
                icon: None,
                status: Status::Background,
            }],
            drawer: Default::default(),
            pins: Vec::new(),
            observed_tray: Vec::new(),
            hovered: None,
        };
        let bounds = Rect::new(40., 0., DaemonBar::divider_width(34.) + 34., 34.);
        let cell = DaemonBar::cells(bounds).next().unwrap().center();
        assert_eq!(module.popup_button(), MouseButton::Left);
        assert!(module.popup_accepts_point(cell, bounds));
        assert!(!module.popup_accepts_point(Point::new(43., 16.), bounds));
        let click = |x| InputEvent::MousePress {
            x,
            y: 16.,
            button: MouseButton::Right,
        };
        assert!(matches!(
            module.handle_event(&click(cell.x), bounds),
            EventResult::Ignored
        ));
        module.apps[0].status = Status::Window {
            address: "d3".into(),
            focused: false,
        };
        assert!(matches!(
            module.handle_event(&click(43.), bounds),
            EventResult::Ignored
        ));
        assert!(
            matches!(module.handle_event(&click(cell.x), bounds), EventResult::Action(Action::HyprDispatch { dispatch }) if dispatch == "focuswindow address:0xd3")
        );
    }

    #[test]
    fn hover_is_individual_and_divider_is_unchanged() {
        let mut module = DaemonBar::new(DaemonBarConfig {
            apps: "chatgpt,slack".into(),
        });
        let bounds = Rect::new(12., 0., DaemonBar::divider_width(34.) + 68., 34.);
        let cells: Vec<_> = DaemonBar::cells(bounds).collect();
        let draw = |module: &DaemonBar| {
            let mut canvas = Pixmap::new(100, 34).unwrap();
            module.render(&mut canvas, &crate::tests::icon_theme(34.), bounds);
            canvas
        };
        let idle = draw(&module);
        let pointer = |x| InputEvent::MouseMove { x, y: 16. };
        assert!(module.paints_own_hover());
        assert!(matches!(
            module.handle_event(&pointer(16.), bounds),
            EventResult::Ignored
        ));
        assert_eq!(idle.data(), draw(&module).data());
        assert!(matches!(
            module.handle_event(&pointer(cells[0].center().x), bounds),
            EventResult::Handled
        ));
        let first = draw(&module);
        assert!(matches!(
            module.handle_event(&pointer(cells[1].center().x), bounds),
            EventResult::Handled
        ));
        let second = draw(&module);
        let changed = |candidate: &Pixmap| {
            (0..100)
                .filter(|&x| (0..34).any(|y| idle.pixel(x, y) != candidate.pixel(x, y)))
                .collect::<Vec<_>>()
        };
        let a = changed(&first);
        let b = changed(&second);
        assert!(
            !a.is_empty()
                && a.iter()
                    .all(|&x| (cells[0].x..cells[0].x + cells[0].width).contains(&(x as f32)))
        );
        assert!(
            !b.is_empty()
                && b.iter()
                    .all(|&x| (cells[1].x..cells[1].x + cells[1].width).contains(&(x as f32)))
        );
        assert!(module.pointer_left());
        assert_eq!(idle.data(), draw(&module).data());
    }

    #[test]
    fn configuration_ignores_duplicates_and_never_treats_paths_as_apps() {
        assert_eq!(
            app_classes(" Chatgpt,chatgpt, firefox, /bin/echo, foot, x.term, max"),
            ["chatgpt", "firefox", "foot", "x.term"]
        );
    }

    #[test]
    fn recognizes_own_process_from_read_only_proc() {
        let uid = std::fs::metadata("/proc/self").unwrap().uid();
        let groups = process_groups(Path::new("/proc"), uid);
        let current = std::fs::read_to_string("/proc/self/comm")
            .unwrap()
            .trim()
            .to_ascii_lowercase();
        assert!(groups.contains_key(&current), "{current:?} missing");
        assert!(groups[&current].pid > 0 && groups[&current].count > 0);
    }
}

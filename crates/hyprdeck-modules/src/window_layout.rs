//! The active workspace's window controls. Geometry is observed, never guessed
//! from the last button pressed; unknown layouts stay in generic tiled mode.
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use hyprdeck_core::ipc::{command, command_socket_path};
use hyprdeck_core::{
    EventResult, InputEvent, ModuleConfigSchema, MouseButton, PanelModule, Pixmap, Point,
    PopupContent, PopupEventResult, Rect, Size, ThemeContext, UpdateContext,
};
use serde::Deserialize;

use crate::render_utils as draw;

pub(crate) const ID: &str = "window_layout";
const ROW: f32 = 36.;
const TOP: f32 = 62.;
const POLL: Duration = Duration::from_millis(900);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Mode {
    #[default]
    Empty,
    Tiled,
    Side,
    Stack,
    Floating,
    Fullscreen,
}
impl Mode {
    fn label(self) -> &'static str {
        match self {
            Self::Empty => "No focused window",
            Self::Tiled => "Tiled",
            Self::Side => "Side by side",
            Self::Stack => "Stacked",
            Self::Floating => "Floating",
            Self::Fullscreen => "Fullscreen",
        }
    }
}

#[derive(Deserialize)]
struct Placement {
    id: i32,
}
#[derive(Deserialize)]
struct Client {
    address: String,
    workspace: Placement,
    at: [i32; 2],
    size: [i32; 2],
    floating: bool,
    fullscreen: u8,
    mapped: bool,
    hidden: bool,
}
#[derive(Deserialize)]
struct Workspace {
    id: i32,
    monitor: String,
    #[serde(rename = "tiledLayout")]
    tiled_layout: Option<String>,
}

#[derive(Default, Clone, Debug, PartialEq, Eq)]
struct Snapshot {
    address: String,
    workspace: i32,
    output: String,
    mode: Mode,
    floating: bool,
    fullscreen: u8,
    dwindle: bool,
    preserve_split: bool,
}

fn split(a: &Client, clients: &[Client]) -> Option<Mode> {
    const MAX_GAP: i64 = 96;
    let bounds = |c: &Client| {
        (
            i64::from(c.at[0]),
            i64::from(c.at[1]),
            i64::from(c.at[0]) + i64::from(c.size[0]),
            i64::from(c.at[1]) + i64::from(c.size[1]),
        )
    };
    let tile = |c: &Client| {
        c.mapped
            && !c.hidden
            && !c.floating
            && c.fullscreen == 0
            && c.workspace.id == a.workspace.id
            && c.address != a.address
    };
    let mut others = clients.iter().filter(|c| tile(c));
    let b = others.next()?;
    // Hyprland does not expose the BSP parent in IPC. Two tiles allow exact
    // orientation; a busy workspace can be ambiguous and stays generic.
    if others.next().is_some() {
        return None;
    }
    let (x, y, r, d) = bounds(a);
    let (bx, by, br, bd) = bounds(b);
    let gap_x = bx.max(x) - r.min(br);
    let gap_y = by.max(y) - d.min(bd);
    match (
        (-2..=MAX_GAP).contains(&gap_x) && gap_y < -8,
        (-2..=MAX_GAP).contains(&gap_y) && gap_x < -8,
    ) {
        (true, false) => Some(Mode::Side),
        (false, true) => Some(Mode::Stack),
        _ => None,
    }
}

async fn read_snapshot() -> Option<Snapshot> {
    let sock = command_socket_path().ok()?;
    let (workspace, active, clients, preserve) =
        tokio::time::timeout(Duration::from_millis(400), async {
            tokio::join!(
                command::hyprctl(&sock, "j/activeworkspace"),
                command::hyprctl(&sock, "j/activewindow"),
                command::hyprctl(&sock, "j/clients"),
                command::hyprctl(&sock, "j/getoption dwindle:preserve_split")
            )
        })
        .await
        .ok()?;
    let w: Workspace = serde_json::from_str(&workspace.ok()?).ok()?;
    let c: Client = active.ok().and_then(|s| serde_json::from_str(&s).ok())?;
    if c.workspace.id != w.id || !c.mapped || c.hidden || !valid_address(&c.address) {
        return None;
    }
    let dwindle = w.tiled_layout.as_deref() == Some("dwindle");
    let mode = if c.fullscreen != 0 {
        Mode::Fullscreen
    } else if c.floating {
        Mode::Floating
    } else if dwindle {
        clients
            .ok()
            .and_then(|data| serde_json::from_str::<Vec<Client>>(&data).ok())
            .and_then(|clients| split(&c, &clients))
            .unwrap_or(Mode::Tiled)
    } else {
        Mode::Tiled
    };
    #[derive(Deserialize)]
    struct OptionValue {
        int: i32,
    }
    let preserve_split = preserve
        .ok()
        .and_then(|data| serde_json::from_str::<OptionValue>(&data).ok())
        .is_some_and(|v| v.int != 0);
    Some(Snapshot {
        address: c.address,
        output: w.monitor,
        workspace: w.id,
        mode,
        floating: c.floating,
        fullscreen: c.fullscreen,
        dwindle,
        preserve_split,
    })
}

pub(crate) fn valid_address(address: &str) -> bool {
    address
        .strip_prefix("0x")
        .is_some_and(|s| !s.is_empty() && s.len() <= 16 && s.bytes().all(|c| c.is_ascii_hexdigit()))
}

#[derive(Default)]
struct Live {
    snapshot: Snapshot,
    queried: Option<Instant>,
    busy: bool,
}

fn refresh(state: &Arc<Mutex<Live>>) {
    let Ok(runtime) = tokio::runtime::Handle::try_current() else {
        return;
    };
    let Ok(mut live) = state.lock() else {
        return;
    };
    if live.busy || live.queried.is_some_and(|at| at.elapsed() < POLL) {
        return;
    }
    live.busy = true;
    let state = state.clone();
    runtime.spawn(async move {
        let value = read_snapshot().await.unwrap_or_default();
        if let Ok(mut live) = state.lock() {
            live.snapshot = value;
            live.busy = false;
            live.queried = Some(Instant::now());
        }
    });
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Choice {
    Side,
    Stack,
    Tile,
    Float,
    Full,
}
const CHOICES: [Choice; 5] = [
    Choice::Side,
    Choice::Stack,
    Choice::Tile,
    Choice::Float,
    Choice::Full,
];

impl Choice {
    fn glyph(self) -> Mode {
        match self {
            Self::Side => Mode::Side,
            Self::Stack => Mode::Stack,
            Self::Tile => Mode::Tiled,
            Self::Float => Mode::Floating,
            Self::Full => Mode::Fullscreen,
        }
    }
    fn label(self, snapshot: &Snapshot) -> &'static str {
        match self {
            Self::Side if snapshot.mode == Mode::Tiled => "Next split: side by side",
            Self::Stack if snapshot.mode == Mode::Tiled => "Next split: stacked",
            Self::Side => "Split side by side",
            Self::Stack => "Stack above / below",
            Self::Tile => "Tile window",
            Self::Float => "Float window",
            Self::Full if snapshot.fullscreen != 0 => "Exit fullscreen",
            Self::Full => "Fullscreen",
        }
    }
    fn command(self, s: &Snapshot) -> Option<String> {
        if !valid_address(&s.address) {
            return None;
        }
        let choice = self.glyph();
        match self {
            Self::Side | Self::Stack if s.dwindle && !s.floating && s.fullscreen == 0 => {
                match s.mode {
                    Mode::Side | Mode::Stack if s.mode == choice => None,
                    Mode::Side | Mode::Stack if s.preserve_split => {
                        Some("layoutmsg rotatesplit 90".into())
                    }
                    Mode::Tiled => Some(
                        match self {
                            Self::Side => "layoutmsg preselect r",
                            _ => "layoutmsg preselect d",
                        }
                        .into(),
                    ),
                    _ => None,
                }
            }
            Self::Tile if s.floating && s.fullscreen == 0 => {
                Some(format!("settiled address:{}", s.address))
            }
            Self::Float if !s.floating && s.fullscreen == 0 => {
                Some(format!("setfloating address:{}", s.address))
            }
            Self::Full => Some(
                if s.fullscreen == 0 {
                    "fullscreenstate 2 2 set"
                } else {
                    "fullscreenstate 0 0 set"
                }
                .into(),
            ),
            _ => None,
        }
    }
}

fn invoke(state: Arc<Mutex<Live>>, expected: Snapshot, choice: Choice) {
    if let Ok(runtime) = tokio::runtime::Handle::try_current() {
        runtime.spawn(async move {
            // Recheck the clicked output/workspace/address before allowing a
            // focus-relative command. Never silently retarget another output.
            if let Some(actual) = read_snapshot().await
                && actual.address == expected.address
                && actual.output == expected.output
                && actual.workspace == expected.workspace
                && let Some(dispatch) = choice.command(&actual)
                && let Ok(socket) = command_socket_path()
            {
                let result = tokio::time::timeout(
                    Duration::from_millis(400),
                    command::hyprctl(&socket, &format!("/dispatch {dispatch}")),
                )
                .await;
                if !matches!(&result, Ok(Ok(answer)) if answer.trim() == "ok") {
                    tracing::warn!(?result, "Window layout dispatch was not accepted");
                }
            }
            if let Ok(mut live) = state.lock() {
                live.queried = None;
            }
        });
    }
}

/// Focused actions are separate from durable workspace defaults.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WorkspaceAction {
    Tile,
    Float,
    Maximize,
    Fullscreen,
}

impl WorkspaceAction {
    pub(crate) const ALL: [Self; 4] = [Self::Tile, Self::Float, Self::Maximize, Self::Fullscreen];
}

#[derive(Default)]
pub(crate) struct FocusedControls {
    state: Arc<Mutex<Live>>,
    shown: Snapshot,
}

impl FocusedControls {
    pub(crate) fn update(&mut self) -> bool {
        refresh(&self.state);
        let latest = self
            .state
            .lock()
            .ok()
            .map(|s| s.snapshot.clone())
            .unwrap_or_default();
        if self.shown == latest {
            false
        } else {
            self.shown = latest;
            true
        }
    }

    pub(crate) fn ready(&self, workspace: i32, output: &str) -> bool {
        self.shown.workspace == workspace
            && self.shown.output == output
            && valid_address(&self.shown.address)
    }

    fn active(&self, action: WorkspaceAction) -> bool {
        match action {
            WorkspaceAction::Tile => !self.shown.floating && self.shown.fullscreen == 0,
            WorkspaceAction::Float => self.shown.floating && self.shown.fullscreen == 0,
            WorkspaceAction::Maximize => self.shown.fullscreen == 1,
            WorkspaceAction::Fullscreen => self.shown.fullscreen >= 2,
        }
    }

    pub(crate) fn presentation(&self, action: WorkspaceAction) -> (&'static str, bool) {
        let active = self.active(action);
        (
            match action {
                WorkspaceAction::Tile => "Tile",
                WorkspaceAction::Float => "Float",
                WorkspaceAction::Maximize if active => "Restore",
                WorkspaceAction::Maximize => "Maximize",
                WorkspaceAction::Fullscreen if active => "Exit full",
                WorkspaceAction::Fullscreen => "Fullscreen",
            },
            active,
        )
    }

    pub(crate) fn act(&self, action: WorkspaceAction) -> bool {
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return false;
        };
        let expected = self.shown.clone();
        if !valid_address(&expected.address) {
            return false;
        }
        let state = self.state.clone();
        runtime.spawn(async move {
            if let Some(actual) = read_snapshot().await
                && actual.address == expected.address
                && actual.workspace == expected.workspace
                && actual.output == expected.output
                && let Ok(socket) = command_socket_path()
            {
                let addr = actual.address;
                let mut operations = Vec::with_capacity(2);
                let zoom_action = |mode: u8| {
                    (format!("fullscreenstate {mode} {mode} set"),
                     format!("window.fullscreen_state({{internal={mode},client={mode},action='set',window='address:{addr}'}})"))
                };
                match action {
                    WorkspaceAction::Tile | WorkspaceAction::Float => {
                        if actual.fullscreen != 0 { operations.push(zoom_action(0)); }
                        let float = action == WorkspaceAction::Float;
                        if actual.floating != float {
                            let (legacy, lua) = if float {("setfloating", "set")} else {("settiled", "unset")};
                            operations.push((format!("{legacy} address:{addr}"),
                                format!("window.float({{action='{lua}',window='address:{addr}'}})")));
                        }
                    }
                    WorkspaceAction::Maximize => operations.push(zoom_action(if actual.fullscreen == 1 {0} else {1})),
                    WorkspaceAction::Fullscreen => operations.push(zoom_action(if actual.fullscreen >= 2 {0} else {2})),
                }
                for (legacy, lua) in operations {
                    let request = format!("/dispatch {legacy}");
                    let mut result = tokio::time::timeout(Duration::from_millis(400), command::hyprctl(&socket, &request)).await;
                    if result.as_ref().is_ok_and(|a| a.as_ref().is_ok_and(|s| s.contains("shorthand for hl.dispatch"))) {
                        let request = format!("/dispatch hl.dsp.{lua}");
                        result = tokio::time::timeout(Duration::from_millis(400), command::hyprctl(&socket, &request)).await;
                    }
                    if !matches!(&result, Ok(Ok(reply)) if reply.trim() == "ok") {
                        tracing::warn!(?result, "Focused window mode was not accepted");
                        break;
                    }
                }
            }
            if let Ok(mut live) = state.lock() { live.queried = None; }
        });
        true
    }
}

fn glyph(canvas: &mut Pixmap, r: Rect, mode: Mode, color: [u8; 4]) {
    let p = |x: f32, y: f32| Point::new(r.x + x * r.width, r.y + y * r.height);
    let mut line =
        |x, y, xx, yy| draw::draw_line(canvas, p(x, y), p(xx, yy), color, (r.width * 0.09).max(1.));
    let box_outline = |line: &mut dyn FnMut(f32, f32, f32, f32), x, y, xx, yy| {
        line(x, y, xx, y);
        line(xx, y, xx, yy);
        line(xx, yy, x, yy);
        line(x, yy, x, y);
    };
    if mode == Mode::Empty {
        line(0.25, 0.5, 0.75, 0.5);
        return;
    }
    if mode == Mode::Fullscreen {
        for (x, y, dx, dy) in [
            (0.12, 0.12, 0.3, 0.3),
            (0.88, 0.12, -0.3, 0.3),
            (0.12, 0.88, 0.3, -0.3),
            (0.88, 0.88, -0.3, -0.3),
        ] {
            line(x, y, x + dx, y);
            line(x, y, x, y + dy);
        }
        return;
    }
    if mode == Mode::Floating {
        line(0.13, 0.66, 0.13, 0.13);
        line(0.13, 0.13, 0.72, 0.13);
        box_outline(&mut line, 0.34, 0.35, 0.89, 0.87);
        return;
    }
    box_outline(&mut line, 0.12, 0.18, 0.88, 0.82);
    match mode {
        Mode::Side => line(0.5, 0.18, 0.5, 0.82),
        Mode::Stack => line(0.12, 0.5, 0.88, 0.5),
        _ => line(0.29, 0.35, 0.71, 0.35),
    }
}

pub(crate) struct WindowLayout {
    state: Arc<Mutex<Live>>,
    snapshot: Snapshot,
}
impl WindowLayout {
    pub(crate) fn new() -> Self {
        Self {
            state: Arc::new(Mutex::new(Live::default())),
            snapshot: Snapshot::default(),
        }
    }
}
impl PanelModule for WindowLayout {
    fn id(&self) -> &str {
        ID
    }
    fn desired_size(&self, theme: &ThemeContext) -> Size {
        Size::new(theme.icon_slot_size, theme.icon_slot_size)
    }
    fn update(&mut self, ctx: &UpdateContext<'_>) -> bool {
        if ctx.hypr_state.focused_monitor == ctx.output_name {
            refresh(&self.state);
        }
        let next = self
            .state
            .lock()
            .ok()
            .filter(|s| {
                s.snapshot.output == ctx.output_name
                    && ctx.hypr_state.active_window.as_ref().is_some_and(|active| {
                        s.snapshot.address.strip_prefix("0x") == Some(active.address.as_str())
                    })
            })
            .map(|s| s.snapshot.clone())
            .unwrap_or_default();
        let changed = self.snapshot != next;
        self.snapshot = next;
        changed
    }
    fn render(&self, canvas: &mut Pixmap, theme: &ThemeContext, bounds: Rect) {
        glyph(
            canvas,
            draw::top_bar_glyph(bounds, theme),
            self.snapshot.mode,
            if self.snapshot.mode == Mode::Empty {
                theme.colors.drawer.muted
            } else {
                theme.colors.drawer.emphasis
            },
        );
    }
    fn handle_event(&mut self, _: &InputEvent, _: Rect) -> EventResult {
        EventResult::Ignored
    }
    fn hover_preview(&self) -> Option<Box<dyn PopupContent>> {
        Some(Box::new(LayoutPreview(self.snapshot.mode)))
    }
    fn has_popup(&self) -> bool {
        true
    }
    fn popup_content(&self) -> Option<Box<dyn PopupContent>> {
        Some(Box::new(LayoutPopup {
            state: self.state.clone(),
            snapshot: self.snapshot.clone(),
            hover: None,
        }))
    }
    fn config_schema(&self) -> ModuleConfigSchema {
        ModuleConfigSchema {
            module_id: ID.into(),
            fields: Vec::new(),
        }
    }
}

struct LayoutPopup {
    state: Arc<Mutex<Live>>,
    snapshot: Snapshot,
    hover: Option<usize>,
}
struct LayoutPreview(Mode);

impl PopupContent for LayoutPreview {
    fn desired_size(&self, _: &ThemeContext) -> Size {
        Size::new(240., 34.)
    }
    fn presentation_scale(&self) -> f32 {
        1.
    }
    fn render(&self, canvas: &mut Pixmap, theme: &ThemeContext, b: Rect) {
        draw::fill_rounded_rect(canvas, b, theme.colors.drawer.background, 5.);
        hyprdeck_core::render::paint_hover(canvas, b, theme.colors.drawer.accent, 5.);
        glyph(
            canvas,
            Rect::new(9., 8., 18., 18.),
            self.0,
            theme.colors.drawer.accent,
        );
        let label = format!("Window layout: {}", self.0.label());
        let font = &theme.fonts.family;
        let width = (b.width - 41.).max(1.);
        let size = 13.
            * ((width - 4.).max(1.) / draw::measure_text_line(&label, font, 13.).max(1.)).min(1.);
        draw::draw_text(
            canvas,
            &label,
            Rect::new(33., 0., width, b.height),
            font,
            size,
            theme.colors.drawer.foreground,
        );
    }
    fn handle_event(&mut self, _: &InputEvent, _: Rect) -> PopupEventResult {
        PopupEventResult::Ignored
    }
    fn update(&mut self) -> bool {
        false
    }
}

impl PopupContent for LayoutPopup {
    fn desired_size(&self, _: &ThemeContext) -> Size {
        Size::new(262., TOP + ROW * 5. + 10.)
    }
    fn presentation_scale(&self) -> f32 {
        1.
    }
    fn render(&self, canvas: &mut Pixmap, theme: &ThemeContext, b: Rect) {
        let c = &theme.colors.drawer;
        draw::fill_rounded_rect(canvas, b, c.background, 8.);
        let face = &theme.fonts.family;
        draw::draw_text(
            canvas,
            "Window layout",
            Rect::new(14., 9., 234., 23.),
            face,
            17.,
            c.emphasis,
        );
        draw::draw_text(
            canvas,
            if matches!(self.snapshot.mode, Mode::Side | Mode::Stack)
                && !self.snapshot.preserve_split
            {
                "Enable preserve_split to rotate"
            } else {
                self.snapshot.mode.label()
            },
            Rect::new(14., 32., 234., 24.),
            face,
            13.,
            c.foreground,
        );
        for (index, choice) in CHOICES.iter().copied().enumerate() {
            let y = TOP + index as f32 * ROW;
            let selectable = choice.command(&self.snapshot).is_some();
            if self.hover == Some(index) && selectable {
                hyprdeck_core::render::paint_hover(
                    canvas,
                    Rect::new(7., y, 248., ROW - 2.),
                    c.accent,
                    8.,
                );
            }
            let ink = if selectable { c.foreground } else { c.muted };
            glyph(
                canvas,
                Rect::new(15., y + 7., 20., 20.),
                choice.glyph(),
                if selectable { c.accent } else { c.muted },
            );
            draw::draw_text(
                canvas,
                choice.label(&self.snapshot),
                Rect::new(45., y, 205., ROW),
                face,
                14.,
                ink,
            );
        }
    }
    fn handle_event(&mut self, event: &InputEvent, bounds: Rect) -> PopupEventResult {
        let row = |x, y| {
            (Rect::new(bounds.x, bounds.y + TOP, bounds.width, ROW * 5.).contains(Point::new(x, y)))
                .then(|| ((y - bounds.y - TOP) / ROW) as usize)
                .filter(|&i| i < CHOICES.len())
        };
        let choice = match *event {
            InputEvent::MouseMove { x, y } => {
                let next = row(x, y);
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
            } => row(x, y),
            InputEvent::KeyPress {
                key: 0xff52 | 0xff54,
                ..
            } => {
                let step = if matches!(*event, InputEvent::KeyPress { key: 0xff52, .. }) {
                    CHOICES.len() - 1
                } else {
                    1
                };
                self.hover = Some(
                    self.hover
                        .map_or(if step == 1 { 0 } else { CHOICES.len() - 1 }, |i| {
                            (i + step) % CHOICES.len()
                        }),
                );
                return PopupEventResult::Handled;
            }
            InputEvent::KeyPress {
                key: 0xff0d | 0x20, ..
            } => self.hover,
            _ => return PopupEventResult::Ignored,
        };
        if let Some(choice) = choice
            .map(|idx| CHOICES[idx])
            .filter(|choice| choice.command(&self.snapshot).is_some())
        {
            invoke(self.state.clone(), self.snapshot.clone(), choice);
            PopupEventResult::Close
        } else {
            PopupEventResult::Ignored
        }
    }
    fn pointer_left(&mut self) -> bool {
        self.hover.take().is_some()
    }
    fn update(&mut self) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn client(addr: &str, at: [i32; 2], size: [i32; 2]) -> Client {
        Client {
            address: addr.into(),
            workspace: Placement { id: 1 },
            at,
            size,
            floating: false,
            fullscreen: 0,
            mapped: true,
            hidden: false,
        }
    }
    #[test]
    fn geometry_reports_simple_splits_but_not_ambiguous_layouts() {
        let a = client("0x123", [0, 0], [300, 400]);
        let b = client("0x124", [315, 0], [300, 400]);
        let c = client("0x125", [0, 415], [300, 400]);
        assert_eq!(split(&a, &[b]), Some(Mode::Side));
        assert_eq!(split(&a, &[c]), Some(Mode::Stack));
        assert_eq!(
            split(
                &a,
                &[
                    client("0x124", [315, 0], [300, 400]),
                    client("0x125", [0, 415], [300, 400])
                ]
            ),
            None
        );
    }
    #[test]
    fn commands_respect_current_layout_and_only_target_valid_windows() {
        let s = Snapshot {
            address: "0xabc".into(),
            mode: Mode::Side,
            dwindle: true,
            preserve_split: true,
            ..Snapshot::default()
        };
        assert_eq!(Choice::Side.command(&s), None);
        assert_eq!(
            Choice::Stack.command(&s).as_deref(),
            Some("layoutmsg rotatesplit 90")
        );
        assert_eq!(
            Choice::Float.command(&s).as_deref(),
            Some("setfloating address:0xabc")
        );
        assert_eq!(Choice::Tile.command(&s), None);
        let unsupported = Snapshot {
            dwindle: false,
            ..s.clone()
        };
        assert_eq!(Choice::Stack.command(&unsupported), None);
        let bad = Snapshot {
            address: "0xabc;exec".into(),
            ..s
        };
        assert_eq!(Choice::Full.command(&bad), None);
    }
}

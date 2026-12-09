//! Desktop controls composed from the existing Sound, Network, and Power popups.

use std::cell::RefCell;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use hyprdeck_core::{
    Action, ConfigField, ConfigFieldType, EventResult, InputEvent, ModuleConfigSchema, MouseButton,
    PanelModule, Pixmap, Point, PopupContent, PopupEventResult, Rect, Size, ThemeContext,
    UpdateContext,
};
use serde::Deserialize;

use crate::{NetworkModule, PowerModule, SoundModule, render_utils as draw};

pub const ID: &str = "quick_controls";
const BG: [u8; 4] = [11, 21, 43, 235];
const CARD: [u8; 4] = [29, 42, 66, 235];
const TEXT: [u8; 4] = [229, 239, 255, 255];
const CYAN: [u8; 4] = [106, 222, 250, 255];
const MUTED: [u8; 4] = [157, 175, 203, 255];
const HEADER: f32 = 54.;
const ROW: f32 = 50.;
const GAP: f32 = 8.;
const MARGIN: f32 = 12.;
const HEADER_BUTTON: f32 = 44.;
const HEADER_BUTTON_GAP: f32 = 8.;
const HEADER_ICON: f32 = 32.;

/// Match the optical footprint of the top-left HyprCube grid.
pub(crate) fn status_glyph(bounds: Rect, theme: &ThemeContext) -> (Rect, f32) {
    let content = draw::top_bar_glyph(bounds, theme);
    (content, (content.width * 0.22).floor().max(1.))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Section {
    Sound,
    Network,
    Power,
}

impl Section {
    const ALL: [Self; 3] = [Self::Sound, Self::Network, Self::Power];

    fn index(self) -> usize {
        self as usize
    }

    fn compact_height(self) -> f32 {
        match self {
            Self::Sound => 76.,
            Self::Network => 58.,
            Self::Power => 104.,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Sound => "Sound",
            Self::Network => "Network",
            Self::Power => "Power",
        }
    }
}

#[derive(Deserialize)]
#[serde(default)]
pub struct QuickControlsConfig {
    sound: crate::sound::SoundConfig,
    network: crate::network::NetworkConfig,
    power: crate::power::PowerConfig,
    hyprcube_command: String,
}

impl Default for QuickControlsConfig {
    fn default() -> Self {
        Self {
            sound: crate::sound::SoundConfig {
                show_mixer: true,
                ..Default::default()
            },
            // Match the standalone module’s serde default, not the derived zero interval.
            network: crate::network::NetworkConfig {
                poll_secs: 5,
                ..Default::default()
            },
            power: Default::default(),
            hyprcube_command: crate::hyprcube::HyprcubeConfig::default().command,
        }
    }
}

fn state_file() -> Option<PathBuf> {
    let directory = std::env::var_os("XDG_STATE_HOME")
        .filter(|v| Path::new(v).is_absolute())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|p| PathBuf::from(p).join(".local/state")))?;
    Some(directory.join("hyprdeck").join("quick-controls.json"))
}

fn load_order(path: Option<&Path>) -> [Section; 3] {
    let saved = path
        .filter(|p| fs::metadata(p).is_ok_and(|m| m.is_file() && m.len() <= 256))
        .and_then(|p| fs::read(p).ok())
        .and_then(|data| serde_json::from_slice::<[Section; 3]>(&data).ok());
    saved
        .filter(|order| Section::ALL.iter().all(|entry| order.contains(entry)))
        .unwrap_or(Section::ALL)
}

fn save_order(path: &Path, order: &[Section; 3]) -> io::Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::other("no state directory"))?;
    fs::create_dir_all(parent)?;
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let tmp = parent.join(format!(
        ".quick-controls-{}-{stamp}.tmp",
        std::process::id()
    ));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp)?;
    let result = (|| {
        serde_json::to_writer(&mut file, order)?;
        file.write_all(b"\n")?;
        file.sync_all()?;
        fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    result
}

use crate::{network::NetworkSummary, power::PowerPopup, sound::SoundPopup};

type LiveNetwork = Arc<Mutex<Option<(NetworkSummary, Box<dyn PopupContent>)>>>;

pub struct QuickControls {
    sound: SoundModule,
    network: NetworkModule,
    power: PowerModule,
    live_network: LiveNetwork,
    hyprcube_command: String,
}

impl QuickControls {
    pub fn new(config: QuickControlsConfig) -> Self {
        Self {
            sound: SoundModule::new(config.sound),
            network: NetworkModule::new(config.network),
            power: PowerModule::new(config.power),
            live_network: Arc::default(),
            hyprcube_command: config.hyprcube_command,
        }
    }
}

impl PanelModule for QuickControls {
    fn id(&self) -> &str {
        ID
    }

    fn desired_size(&self, theme: &ThemeContext) -> Size {
        Size::new(theme.icon_slot_size, theme.icon_slot_size)
    }

    fn update(&mut self, ctx: &UpdateContext<'_>) -> bool {
        self.sound.update(ctx);
        if self.network.update(ctx)
            && let Ok(mut latest) = self.live_network.lock()
        {
            *latest = self
                .network
                .popup_content()
                .map(|popup| (self.network.compact_snapshot(), popup));
        }
        false
    }

    fn render(&self, canvas: &mut Pixmap, theme: &ThemeContext, bounds: Rect) {
        let (glyph, stroke) = status_glyph(bounds, theme);
        for y in [
            glyph.y,
            (glyph.center().y - stroke / 2.).round(),
            glyph.y + glyph.height - stroke,
        ] {
            draw::fill_rect(
                canvas,
                Rect::new(glyph.x, y, glyph.width, stroke),
                theme.colors.foreground,
            );
        }
    }

    fn handle_event(&mut self, _: &InputEvent, _: Rect) -> EventResult {
        EventResult::Ignored
    }

    fn config_schema(&self) -> ModuleConfigSchema {
        ModuleConfigSchema {
            module_id: ID.into(),
            fields: vec![ConfigField {
                key: "hyprcube_command".into(),
                label: "HyprCube executable".into(),
                description: "Program opened by the Settings gear.".into(),
                field_type: ConfigFieldType::Text {
                    default: crate::hyprcube::HyprcubeConfig::default().command,
                },
            }],
        }
    }

    fn has_popup(&self) -> bool {
        true
    }

    fn popup_content(&self) -> Option<Box<dyn PopupContent>> {
        Some(Box::new(
            ControlsDrawer::new(
                [
                    self.sound.popup_content()?,
                    self.network.popup_content()?,
                    self.power.popup_content()?,
                ],
                Arc::clone(&self.live_network),
                self.sound.popup(),
                self.network.compact_snapshot(),
                self.power.popup(),
                state_file(),
            )
            .with_hyprcube(self.hyprcube_command.clone()),
        ))
    }
}

#[derive(Clone, Copy)]
struct CardLayout {
    section: Section,
    header: Rect,
    body: Option<Rect>,
}

#[derive(Clone, Copy)]
struct Drag {
    section: Section,
    over: Section,
}

enum HeaderIcon {
    Settings,
    Padlock { open: bool },
}

struct ControlsDrawer {
    order: [Section; 3],
    expanded: [bool; 3],
    children: [Box<dyn PopupContent>; 3],
    live_network: LiveNetwork,
    compact_sound: SoundPopup,
    network_summary: NetworkSummary,
    compact_power: PowerPopup,
    editing: bool,
    drag: Option<Drag>,
    child_grab: Option<Section>,
    scroll: f32,
    layout: RefCell<Vec<CardLayout>>,
    limit: RefCell<f32>,
    alert: bool,
    path: Option<PathBuf>,
    hyprcube_command: String,
}

impl ControlsDrawer {
    fn new(
        children: [Box<dyn PopupContent>; 3],
        live_network: LiveNetwork,
        compact_sound: SoundPopup,
        network_summary: NetworkSummary,
        compact_power: PowerPopup,
        path: Option<PathBuf>,
    ) -> Self {
        Self {
            order: load_order(path.as_deref()),
            expanded: [false; 3],
            children,
            live_network,
            compact_sound,
            network_summary,
            compact_power,
            editing: false,
            drag: None,
            child_grab: None,
            scroll: 0.,
            layout: RefCell::default(),
            limit: RefCell::default(),
            alert: false,
            path,
            hyprcube_command: crate::hyprcube::HyprcubeConfig::default().command,
        }
    }

    fn with_hyprcube(mut self, command: String) -> Self {
        self.hyprcube_command = command;
        self
    }

    fn header_buttons(bounds: Rect) -> (Rect, Rect) {
        let edge = bounds.x + bounds.width - MARGIN;
        let y = bounds.y + (HEADER - HEADER_BUTTON) / 2.;
        let gear = Rect::new(edge - HEADER_BUTTON, y, HEADER_BUTTON, HEADER_BUTTON);
        let edit = Rect::new(
            gear.x - HEADER_BUTTON_GAP - HEADER_BUTTON,
            y,
            HEADER_BUTTON,
            HEADER_BUTTON,
        );
        (edit, gear)
    }

    fn paint_header_icon(canvas: &mut Pixmap, button: Rect, icon: HeaderIcon, selected: bool) {
        draw::fill_rounded_rect(
            canvas,
            button,
            if selected { [29, 82, 109, 255] } else { CARD },
            6.,
        );
        let padding = (HEADER_BUTTON - HEADER_ICON) / 2.;
        let bounds = button.inset(padding, padding, padding, padding);
        let center = bounds.center();
        match icon {
            HeaderIcon::Settings => {
                let mut shape = tiny_skia::PathBuilder::new();
                // Eight angular teeth, an even/odd center hole, and real
                // vector edges at native buffer scale.
                for point in 0..32 {
                    let angle = (point as f32 - 0.5) * std::f32::consts::TAU / 32.;
                    let radius = if matches!(point % 4, 1 | 2) {
                        15.
                    } else {
                        11.8
                    };
                    let (dy, dx) = angle.sin_cos();
                    let (x, y) = (center.x + dx * radius, center.y + dy * radius);
                    if point == 0 {
                        shape.move_to(x, y);
                    } else {
                        shape.line_to(x, y);
                    }
                }
                shape.close();
                shape.push_circle(center.x, center.y, 5.4);
                if let Some(path) = shape.finish() {
                    let mut paint = tiny_skia::Paint::default();
                    paint.set_color_rgba8(CYAN[0], CYAN[1], CYAN[2], CYAN[3]);
                    paint.anti_alias = true;
                    canvas.fill_path(
                        &path,
                        &paint,
                        tiny_skia::FillRule::EvenOdd,
                        hyprdeck_core::popup::raster_transform(),
                        None,
                    );
                }
            }
            HeaderIcon::Padlock { open } => {
                let body = Rect::new(center.x - 11., center.y - 1., 22., 16.);
                let y = center.y - 8.;
                let stem = if open { -5. } else { -1. };
                let offset = if open { -3. } else { 0. };
                let mut shape = tiny_skia::PathBuilder::new();
                shape.move_to(center.x - 7. + offset, center.y + stem);
                shape.line_to(center.x - 7. + offset, y);
                shape.cubic_to(
                    center.x - 7. + offset,
                    y - 9.,
                    center.x + 7. + offset,
                    y - 9.,
                    center.x + 7. + offset,
                    y,
                );
                shape.line_to(center.x + 7. + offset, center.y - 1.);
                if let Some(path) = shape.finish() {
                    let mut paint = tiny_skia::Paint::default();
                    paint.set_color_rgba8(CYAN[0], CYAN[1], CYAN[2], CYAN[3]);
                    paint.anti_alias = true;
                    canvas.stroke_path(
                        &path,
                        &paint,
                        &tiny_skia::Stroke {
                            width: 2.3,
                            ..Default::default()
                        },
                        hyprdeck_core::popup::raster_transform(),
                        None,
                    );
                }
                draw::fill_rounded_rect(
                    canvas,
                    body,
                    if selected { [29, 82, 109, 255] } else { CARD },
                    3.,
                );
                draw::stroke_rounded_rect(canvas, body, CYAN, 3., 2.2);
                draw::fill_circle(canvas, Point::new(center.x, center.y + 6.5), 2., CYAN);
            }
        }
    }

    fn layout(&self, theme: &ThemeContext, bounds: Rect) -> Vec<CardLayout> {
        let width = (bounds.width - 2. * MARGIN).max(0.);
        let mut y = MARGIN;
        let rows: Vec<_> = self
            .order
            .iter()
            .map(|&section| {
                let height = if self.editing {
                    ROW
                } else {
                    section.compact_height()
                };
                let header = Rect::new(MARGIN, y, width, height);
                let body = (self.expanded[section.index()] && !self.editing).then(|| {
                    Rect::new(
                        MARGIN + 8.,
                        y + height,
                        (width - 16.).max(0.),
                        self.children[section.index()].desired_size(theme).height,
                    )
                });
                y += height + body.map_or(0., |r| r.height + 8.) + GAP;
                CardLayout {
                    section,
                    header,
                    body,
                }
            })
            .collect();
        let limit = (y + MARGIN - GAP - (bounds.height - HEADER)).max(0.);
        *self.limit.borrow_mut() = limit;
        let offset = self.scroll.min(limit);
        rows.into_iter()
            .map(|mut row| {
                row.header.y -= offset;
                if let Some(body) = &mut row.body {
                    body.y -= offset;
                }
                row
            })
            .collect()
    }

    fn hovered_section(&self, x: f32, y: f32) -> Option<Section> {
        let point = Point::new(x, y - HEADER);
        self.layout
            .borrow()
            .iter()
            .find(|row| row.header.contains(point))
            .map(|row| row.section)
    }

    fn compact_icon(h: Rect) -> Rect {
        Rect::new(h.x + 12., h.y + (h.height - 24.) * 0.5, 24., 24.)
    }

    fn compact_slider(h: Rect) -> Rect {
        Rect::new(h.x + 50., h.y + 42., (h.width - 124.).max(1.), 26.)
    }

    fn power_grid(h: Rect) -> Rect {
        Rect::new(h.x + 50., h.y + 34., (h.width - 64.).max(0.), 61.)
    }

    fn compact_action(&mut self, event: &InputEvent, x: f32, y: f32) -> PopupEventResult {
        if self.editing || (y < HEADER && !self.compact_sound.is_dragging()) {
            return PopupEventResult::Ignored;
        }
        let y = y - HEADER;
        let point = Point::new(x, y);
        let local = match *event {
            InputEvent::MousePress { button, .. } => InputEvent::MousePress { x, y, button },
            InputEvent::MouseMove { .. } => InputEvent::MouseMove { x, y },
            InputEvent::MouseRelease { button, .. } => InputEvent::MouseRelease { x, y, button },
            _ => return PopupEventResult::Ignored,
        };
        for row in self.layout.borrow().iter() {
            let h = row.header;
            if row.section == Section::Sound
                && (self.compact_sound.is_dragging() || h.contains(point))
            {
                let response = self.compact_sound.handle_compact(
                    &local,
                    Self::compact_icon(h),
                    Self::compact_slider(h),
                );
                return response;
            }
            if row.section == Section::Power
                && h.contains(point)
                && matches!(
                    local,
                    InputEvent::MousePress {
                        button: MouseButton::Left,
                        ..
                    }
                )
            {
                return self.compact_power.handle_grid(point, Self::power_grid(h));
            }
        }
        PopupEventResult::Ignored
    }

    fn render_compact_row(&self, list: &mut Pixmap, theme: &ThemeContext, row: &CardLayout) {
        let h = row.header;
        let font = &theme.fonts.family;
        let title = Rect::new(h.x + 50., h.y + 4., (h.width - 100.).max(0.), 28.);
        let icon = Self::compact_icon(h);
        draw::draw_text(list, row.section.label(), title, font, 17., TEXT);
        match row.section {
            Section::Sound => {
                let slider = Self::compact_slider(h);
                self.compact_sound.render_compact(
                    list,
                    theme,
                    icon,
                    slider,
                    Rect::new(slider.x + slider.width + 4., slider.y, 55., slider.height),
                );
            }
            Section::Network => self.network_summary.render(
                list,
                theme,
                icon,
                Rect::new(h.x + 50., h.y + 31., (h.width - 64.).max(0.), 22.),
            ),
            Section::Power => {
                draw::draw_text_centered(list, "⏻", icon, font, 21., CYAN);
                self.compact_power
                    .render_grid(list, theme, Self::power_grid(h));
            }
        }
    }

    fn reorder(&mut self, from: Section, to: Section) -> bool {
        if from == to {
            return false;
        }
        let a = self
            .order
            .iter()
            .position(|s| *s == from)
            .expect("valid order");
        let b = self
            .order
            .iter()
            .position(|s| *s == to)
            .expect("valid order");
        if a < b {
            self.order[a..=b].rotate_left(1);
        } else {
            self.order[b..=a].rotate_right(1);
        }
        self.alert = self
            .path
            .as_deref()
            .is_none_or(|path| save_order(path, &self.order).is_err());
        true
    }

    fn forward(&mut self, event: &InputEvent, x: f32, y: f32) -> PopupEventResult {
        let mut selected = None;
        let expanded = !self.editing && y >= HEADER;
        let point = Point::new(x, y - HEADER);
        for row in self.layout.borrow().iter() {
            if let Some(body) = row.body
                && (self.child_grab == Some(row.section) || (expanded && body.contains(point)))
            {
                selected = Some((row.section, body));
                break;
            }
        }
        let Some((section, body)) = selected else {
            return PopupEventResult::Ignored;
        };
        let local = match *event {
            InputEvent::MousePress { button, .. } => InputEvent::MousePress {
                x: x - body.x,
                y: y - HEADER - body.y,
                button,
            },
            InputEvent::MouseRelease { button, .. } => InputEvent::MouseRelease {
                x: x - body.x,
                y: y - HEADER - body.y,
                button,
            },
            InputEvent::MouseMove { .. } => InputEvent::MouseMove {
                x: x - body.x,
                y: y - HEADER - body.y,
            },
            _ => return PopupEventResult::Ignored,
        };
        let child = &mut self.children[section.index()];
        let response = child.handle_event(&local, Rect::new(0., 0., body.width, body.height));
        self.child_grab = child.is_dragging().then_some(section);
        response
    }
}

fn blit(dst: &mut Pixmap, src: &Pixmap, x: i32, y: i32) {
    dst.draw_pixmap(
        x,
        y,
        src.as_ref(),
        &tiny_skia::PixmapPaint::default(),
        tiny_skia::Transform::identity(),
        None,
    );
}

impl PopupContent for ControlsDrawer {
    fn desired_size(&self, _: &ThemeContext) -> Size {
        Size::new(412., 680.)
    }

    fn presentation_scale(&self) -> f32 {
        1.
    }

    fn render(&self, canvas: &mut Pixmap, theme: &ThemeContext, bounds: Rect) {
        canvas.fill(tiny_skia::Color::TRANSPARENT);
        draw::fill_rect(canvas, bounds, BG);
        let font = &theme.fonts.family;
        draw::draw_text(
            canvas,
            "Quick Controls",
            Rect::new(16., 8., 226., 36.),
            font,
            22.,
            TEXT,
        );
        let (edit, gear) = Self::header_buttons(bounds);
        Self::paint_header_icon(
            canvas,
            edit,
            HeaderIcon::Padlock { open: self.editing },
            self.editing,
        );
        Self::paint_header_icon(canvas, gear, HeaderIcon::Settings, false);
        let scale = hyprdeck_core::popup::raster_scale();
        let start = (HEADER * scale).round() as u32;
        let Some(mut list) = Pixmap::new(canvas.width(), canvas.height().saturating_sub(start))
        else {
            return;
        };
        let rows = self.layout(theme, bounds);
        let viewport = bounds.height - HEADER;
        for row in &rows {
            let h = row.header;
            let bottom = row.body.map_or(h.y + h.height, |r| r.y + r.height + 8.);
            if bottom <= 0. || h.y >= viewport {
                continue;
            }
            let target = self.drag.is_some_and(|drag| drag.over == row.section);
            let moving = self.drag.is_some_and(|drag| drag.section == row.section);
            draw::fill_rounded_rect(
                &mut list,
                Rect::new(h.x, h.y, h.width, bottom - h.y),
                if target { [34, 82, 110, 245] } else { CARD },
                8.,
            );
            if self.editing {
                draw::draw_text(
                    &mut list,
                    row.section.label(),
                    Rect::new(h.x + 14., h.y, (h.width - 56.).max(0.), ROW),
                    font,
                    17.,
                    if moving { CYAN } else { TEXT },
                );
            } else {
                self.render_compact_row(&mut list, theme, row);
            }
            let icon = if self.editing {
                "≡"
            } else if row.body.is_some() {
                "−"
            } else {
                "+"
            };
            draw::draw_text_centered(
                &mut list,
                icon,
                Rect::new(
                    h.x + h.width - 40.,
                    h.y,
                    34.,
                    if self.editing { ROW } else { 36. },
                ),
                font,
                21.,
                CYAN,
            );
            if let Some(body) = row.body
                && body.y + body.height > 0.
                && body.y < viewport
                && let Some(mut child) = Pixmap::new(
                    (body.width * scale).ceil() as u32,
                    (body.height * scale).ceil() as u32,
                )
            {
                self.children[row.section.index()].render(
                    &mut child,
                    theme,
                    Rect::new(0., 0., body.width, body.height),
                );
                blit(
                    &mut list,
                    &child,
                    (body.x * scale).round() as i32,
                    (body.y * scale).round() as i32,
                );
            }
        }
        if self.editing {
            let note_y = rows.last().map_or(MARGIN + 12., |r| r.header.y + ROW + 12.);
            let note = if self.alert {
                "Order couldn’t be saved."
            } else {
                "Drag a section to reorder. Lock to finish."
            };
            draw::draw_text(
                &mut list,
                note,
                Rect::new(MARGIN + 4., note_y, bounds.width - 2. * MARGIN, 25.),
                font,
                14.,
                MUTED,
            );
        }
        *self.layout.borrow_mut() = rows;
        blit(canvas, &list, 0, start as i32);
    }

    fn handle_event(&mut self, event: &InputEvent, bounds: Rect) -> PopupEventResult {
        match *event {
            InputEvent::MousePress {
                x,
                y,
                button: MouseButton::Left,
            } => {
                let (edit, gear) = Self::header_buttons(bounds);
                let point = Point::new(x, y);
                if gear.contains(point) {
                    return PopupEventResult::Action(Action::Exec {
                        command: self.hyprcube_command.clone(),
                        args: Vec::new(),
                    });
                }
                if edit.contains(point) {
                    self.editing = !self.editing;
                    self.drag = None;
                    self.scroll = 0.;
                    return PopupEventResult::Handled;
                }
                let compact = self.compact_action(event, x, y);
                if !matches!(compact, PopupEventResult::Ignored) {
                    return compact;
                }
                if y >= HEADER
                    && let Some(section) = self.hovered_section(x, y)
                {
                    if self.editing {
                        self.drag = Some(Drag {
                            section,
                            over: section,
                        });
                    } else {
                        let title_clicked =
                            self.layout.borrow().iter().any(|row| {
                                row.section == section && y - HEADER < row.header.y + 36.
                            });
                        if !title_clicked {
                            return PopupEventResult::Ignored;
                        }
                        self.expanded[section.index()] = !self.expanded[section.index()];
                    }
                    return PopupEventResult::Handled;
                }
                self.forward(event, x, y)
            }
            InputEvent::MouseMove { x, y } if self.drag.is_some() => {
                if let Some(over) = self.hovered_section(x, y)
                    && let Some(drag) = &mut self.drag
                    && over != drag.over
                {
                    drag.over = over;
                    return PopupEventResult::Handled;
                }
                PopupEventResult::Ignored
            }
            InputEvent::MouseRelease {
                x,
                y,
                button: MouseButton::Left,
            } if self.drag.is_some() => {
                let drag = self.drag.take().expect("active drag");
                if let Some(over) = self.hovered_section(x, y) {
                    self.reorder(drag.section, over);
                }
                PopupEventResult::Handled
            }
            InputEvent::MouseMove { x, y }
            | InputEvent::MouseRelease { x, y, .. }
            | InputEvent::MousePress { x, y, .. } => {
                let compact = self.compact_action(event, x, y);
                if matches!(compact, PopupEventResult::Ignored) {
                    self.forward(event, x, y)
                } else {
                    compact
                }
            }
            InputEvent::Scroll { dy, .. } if dy.is_finite() && !self.editing => {
                self.scroll = (self.scroll + dy.signum() * 48.).clamp(0., *self.limit.borrow());
                PopupEventResult::Handled
            }
            _ => PopupEventResult::Ignored,
        }
    }

    fn update(&mut self) -> bool {
        let mut dirty = self.compact_sound.update() && !self.editing;
        if let Ok(mut latest) = self.live_network.try_lock()
            && let Some((summary, content)) = latest.take()
        {
            self.children[Section::Network.index()] = content;
            self.network_summary = summary;
            dirty |= !self.editing;
        }
        for section in Section::ALL {
            if self.children[section.index()].update()
                && self.expanded[section.index()]
                && !self.editing
            {
                dirty = true;
            }
        }
        dirty
    }

    fn is_dragging(&self) -> bool {
        self.drag.is_some() || self.child_grab.is_some() || self.compact_sound.is_dragging()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn theme() -> ThemeContext {
        use hyprdeck_core::{ColorPalette, FontConfig, Padding, ResolvedModuleStyles};
        ThemeContext {
            colors: ColorPalette {
                background: BG,
                foreground: TEXT,
                accent: CYAN,
                urgent: [204, 0, 0, 255],
                separator: MUTED,
            },
            fonts: FontConfig {
                family: "sans-serif".into(),
                size: 13.,
                bold_family: None,
                mono_family: None,
            },
            padding: Padding::default(),
            border_radius: 0.,
            opacity: 1.,
            icon_slot_size: 24.,
            icon_padding: 2.,
            verbose_text_padding: 2.,
            module_styles: ResolvedModuleStyles::default(),
        }
    }

    fn press(x: f32, y: f32) -> InputEvent {
        InputEvent::MousePress {
            x,
            y,
            button: MouseButton::Left,
        }
    }

    #[test]
    fn drag_is_locked_until_unlock_and_reopens_with_saved_order() {
        let module = QuickControls::new(QuickControlsConfig::default());
        let dir = std::env::temp_dir().join(format!("hyprdeck-quick-edit-{}", std::process::id()));
        let file = dir.join("quick-controls.json");
        let open = || {
            ControlsDrawer::new(
                [
                    module.sound.popup_content().unwrap(),
                    module.network.popup_content().unwrap(),
                    module.power.popup_content().unwrap(),
                ],
                Arc::default(),
                module.sound.popup(),
                module.network.compact_snapshot(),
                module.power.popup(),
                Some(file.clone()),
            )
        };
        let mut drawer = open();
        let mut pixmap = Pixmap::new(412, 600).unwrap();
        let bounds = Rect::new(0., 0., 412., 600.);
        let theme = theme();
        drawer.render(&mut pixmap, &theme, bounds);
        assert_eq!(drawer.layout.borrow().len(), 3);
        assert!(!drawer.editing && drawer.drag.is_none());
        assert!(matches!(
            drawer.handle_event(
                &press(ControlsDrawer::header_buttons(bounds).0.center().x, 26.),
                bounds,
            ),
            PopupEventResult::Handled
        ));
        drawer.render(&mut pixmap, &theme, bounds);
        assert!(drawer.editing && drawer.layout.borrow().iter().all(|r| r.body.is_none()));
        drawer.handle_event(&press(200., 207.), bounds);
        assert!(drawer.is_dragging());
        drawer.handle_event(&InputEvent::MouseMove { x: 200., y: 91. }, bounds);
        assert!(matches!(
            drawer.handle_event(
                &InputEvent::MouseRelease {
                    x: 200.,
                    y: 91.,
                    button: MouseButton::Left
                },
                bounds,
            ),
            PopupEventResult::Handled
        ));
        assert_eq!(
            drawer.order,
            [Section::Power, Section::Sound, Section::Network]
        );
        assert_eq!(open().order, drawer.order);
        assert!(!open().editing);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn fixed_square_header_controls_toggle_edit_and_launch_settings_separately() {
        let module =
            QuickControls::new(toml::from_str("hyprcube_command = '/fixture/hyprcube'").unwrap());
        let mut drawer = module.popup_content().unwrap();
        let bounds = Rect::new(0., 0., 412., 600.);
        let (edit, gear) = ControlsDrawer::header_buttons(bounds);
        assert_eq!(edit.width, edit.height);
        assert_eq!(gear.width, gear.height);
        assert_eq!(edit.width, gear.width);
        assert!(edit.x + edit.width < gear.x);
        let mut locked = Pixmap::new(412, 600).unwrap();
        let mut unlocked = Pixmap::new(412, 600).unwrap();
        let theme = theme();
        drawer.render(&mut locked, &theme, bounds);
        assert!(matches!(
            drawer.handle_event(&press(edit.center().x, edit.center().y), bounds),
            PopupEventResult::Handled
        ));
        drawer.render(&mut unlocked, &theme, bounds);
        assert_ne!(
            locked.pixel(edit.x as u32 + 8, edit.y as u32 + 8),
            unlocked.pixel(edit.x as u32 + 8, edit.y as u32 + 8)
        );
        for y in gear.y as u32..(gear.y + gear.height) as u32 {
            for x in gear.x as u32..(gear.x + gear.width) as u32 {
                assert_eq!(
                    locked.pixel(x, y),
                    unlocked.pixel(x, y),
                    "gear remains fixed in edit mode"
                );
            }
        }
        assert!(matches!(
            drawer.handle_event(&press(gear.center().x, gear.center().y), bounds),
            PopupEventResult::Action(Action::Exec { command, args }) if command == "/fixture/hyprcube" && args.is_empty()
        ));
    }

    #[test]
    fn power_section_uses_configured_action_without_running_it() {
        let config: QuickControlsConfig = toml::from_str(
            r#"[power.commands]
lock = "fixture-lock --test"
"#,
        )
        .unwrap();
        let module = QuickControls::new(config);
        let mut drawer = ControlsDrawer::new(
            [
                module.sound.popup_content().unwrap(),
                module.network.popup_content().unwrap(),
                module.power.popup_content().unwrap(),
            ],
            Arc::default(),
            module.sound.popup(),
            module.network.compact_snapshot(),
            module.power.popup(),
            None,
        );
        let mut pixmap = Pixmap::new(412, 600).unwrap();
        let bounds = Rect::new(0., 0., 412., 600.);
        let theme = theme();
        drawer.render(&mut pixmap, &theme, bounds);
        let h = drawer
            .layout
            .borrow()
            .iter()
            .find(|r| r.section == Section::Power)
            .unwrap()
            .header;
        let grid = ControlsDrawer::power_grid(h);
        assert!(
            matches!(drawer.handle_event(&press(grid.x + 15., HEADER + grid.y + 10.), bounds),
                PopupEventResult::Action(hyprdeck_core::Action::Exec { command, args })
                    if command == "fixture-lock" && args == ["--test"],
            )
        );
        drawer.expanded = [false, true, true];
        drawer.render(&mut pixmap, &theme, bounds);
        let body = drawer
            .layout
            .borrow()
            .iter()
            .find(|r| r.section == Section::Power)
            .unwrap()
            .body
            .unwrap();
        assert!(matches!(
            drawer.handle_event(&press(body.x + 40., HEADER + body.y + 18.), bounds),
            PopupEventResult::Action(hyprdeck_core::Action::Exec { command, args })
                if command == "fixture-lock" && args == ["--test"],
        ));
    }

    #[test]
    fn order_round_trips_and_duplicates_fall_back() {
        let dir = std::env::temp_dir().join(format!("hyprdeck-quick-order-{}", std::process::id()));
        let file = dir.join("quick-controls.json");
        let reversed = [Section::Power, Section::Network, Section::Sound];
        assert_eq!(load_order(Some(&file)), Section::ALL);
        save_order(&file, &reversed).unwrap();
        assert_eq!(load_order(Some(&file)), reversed);
        fs::write(&file, br#"["network","network","power"]"#).unwrap();
        assert_eq!(load_order(Some(&file)), Section::ALL);
        fs::remove_dir_all(dir).unwrap();
    }
}

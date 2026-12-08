//! Desktop controls composed from the existing Sound, Network, and Power popups.

use std::cell::RefCell;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use hyprdeck_core::{
    EventResult, InputEvent, ModuleConfigSchema, MouseButton, PanelModule, Pixmap, Point,
    PopupContent, PopupEventResult, Rect, Size, ThemeContext, UpdateContext,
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
}

impl Default for QuickControlsConfig {
    fn default() -> Self {
        Self {
            sound: Default::default(),
            // Match the standalone module’s serde default, not the derived zero interval.
            network: crate::network::NetworkConfig {
                poll_secs: 5,
                ..Default::default()
            },
            power: Default::default(),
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

type LiveNetwork = Arc<Mutex<Option<Box<dyn PopupContent>>>>;

pub struct QuickControls {
    sound: SoundModule,
    network: NetworkModule,
    power: PowerModule,
    live_network: LiveNetwork,
}

impl QuickControls {
    pub fn new(config: QuickControlsConfig) -> Self {
        Self {
            sound: SoundModule::new(config.sound),
            network: NetworkModule::new(config.network),
            power: PowerModule::new(config.power),
            live_network: Arc::default(),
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
            *latest = self.network.popup_content();
        }
        false
    }

    fn render(&self, canvas: &mut Pixmap, theme: &ThemeContext, bounds: Rect) {
        let r = draw::icon_content_rect(bounds, theme.icon_padding);
        let width = r.width.min(r.height) * 0.75;
        let center = r.center();
        for dy in [-0.22, 0.0, 0.22] {
            draw::fill_rounded_rect(
                canvas,
                Rect::new(
                    center.x - width / 2.,
                    center.y + dy * width - 0.85,
                    width,
                    1.7,
                ),
                theme.colors.foreground,
                0.85,
            );
        }
    }

    fn handle_event(&mut self, _: &InputEvent, _: Rect) -> EventResult {
        EventResult::Ignored
    }

    fn config_schema(&self) -> ModuleConfigSchema {
        ModuleConfigSchema {
            module_id: ID.into(),
            fields: vec![],
        }
    }

    fn has_popup(&self) -> bool {
        true
    }

    fn popup_content(&self) -> Option<Box<dyn PopupContent>> {
        Some(Box::new(ControlsDrawer::new(
            [
                self.sound.popup_content()?,
                self.network.popup_content()?,
                self.power.popup_content()?,
            ],
            Arc::clone(&self.live_network),
            state_file(),
        )))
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

struct ControlsDrawer {
    order: [Section; 3],
    expanded: [bool; 3],
    children: [Box<dyn PopupContent>; 3],
    live_network: LiveNetwork,
    editing: bool,
    drag: Option<Drag>,
    child_grab: Option<Section>,
    scroll: f32,
    layout: RefCell<Vec<CardLayout>>,
    limit: RefCell<f32>,
    alert: bool,
    path: Option<PathBuf>,
}

impl ControlsDrawer {
    fn new(
        children: [Box<dyn PopupContent>; 3],
        live_network: LiveNetwork,
        path: Option<PathBuf>,
    ) -> Self {
        Self {
            order: load_order(path.as_deref()),
            expanded: [true, false, false],
            children,
            live_network,
            editing: false,
            drag: None,
            child_grab: None,
            scroll: 0.,
            layout: RefCell::default(),
            limit: RefCell::default(),
            alert: false,
            path,
        }
    }

    fn edit_rect(bounds: Rect) -> Rect {
        Rect::new((bounds.width - 106.).max(0.), 9., 92., 34.)
    }

    fn layout(&self, theme: &ThemeContext, bounds: Rect) -> Vec<CardLayout> {
        let width = (bounds.width - 2. * MARGIN).max(0.);
        let mut y = MARGIN;
        let rows: Vec<_> = self
            .order
            .iter()
            .map(|&section| {
                let header = Rect::new(MARGIN, y, width, ROW);
                let body = (self.expanded[section.index()] && !self.editing).then(|| {
                    Rect::new(
                        MARGIN + 8.,
                        y + ROW,
                        (width - 16.).max(0.),
                        self.children[section.index()].desired_size(theme).height,
                    )
                });
                y += ROW + body.map_or(0., |r| r.height + 8.) + GAP;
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
        let edit = Self::edit_rect(bounds);
        draw::fill_rounded_rect(
            canvas,
            edit,
            if self.editing {
                [29, 82, 109, 255]
            } else {
                CARD
            },
            7.,
        );
        draw::draw_text_centered(
            canvas,
            if self.editing { "Lock" } else { "Unlock" },
            edit,
            font,
            14.,
            CYAN,
        );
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
            let header_text = Rect::new(h.x + 14., h.y, (h.width - 56.).max(0.), ROW);
            draw::draw_text(
                &mut list,
                row.section.label(),
                header_text,
                font,
                17.,
                if moving { CYAN } else { TEXT },
            );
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
                Rect::new(h.x + h.width - 40., h.y, 34., ROW),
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
                if Self::edit_rect(bounds).contains(Point::new(x, y)) {
                    self.editing = !self.editing;
                    self.drag = None;
                    self.scroll = 0.;
                    return PopupEventResult::Handled;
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
            | InputEvent::MousePress { x, y, .. } => self.forward(event, x, y),
            InputEvent::Scroll { dy, .. } if dy.is_finite() && !self.editing => {
                self.scroll = (self.scroll + dy.signum() * 48.).clamp(0., *self.limit.borrow());
                PopupEventResult::Handled
            }
            _ => PopupEventResult::Ignored,
        }
    }

    fn update(&mut self) -> bool {
        let mut dirty = false;
        if let Ok(mut latest) = self.live_network.try_lock()
            && let Some(content) = latest.take()
        {
            self.children[Section::Network.index()] = content;
            dirty = self.expanded[Section::Network.index()];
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
        self.drag.is_some() || self.child_grab.is_some()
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
            drawer.handle_event(&press(350., 26.), bounds),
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
            None,
        );
        let mut pixmap = Pixmap::new(412, 600).unwrap();
        let bounds = Rect::new(0., 0., 412., 600.);
        let theme = theme();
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

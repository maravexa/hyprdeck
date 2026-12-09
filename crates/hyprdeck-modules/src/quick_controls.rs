//! Desktop controls composed from the existing Sound, Network, and Power popups.

use std::cell::RefCell;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use hyprdeck_core::{
    Action, ConfigField, ConfigFieldType, EventResult, InputEvent, ModuleConfigSchema, MouseButton,
    PanelModule, Pixmap, Point, PopupContent, PopupEventResult, Rect, Size, ThemeContext,
    UpdateContext,
};
use serde::Deserialize;

use crate::{
    NetworkModule, PowerModule, SoundModule,
    network::{NetworkFocus, NetworkSummary},
    power::{PowerFocus, PowerPopup},
    render_utils as draw,
    sound::SoundPopup,
};

#[path = "saver_stream.rs"]
mod saver_stream;
use saver_stream::{SaverCatalog, SaverStream, StreamState};

pub const ID: &str = "quick_controls";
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
    Screensaver,
    Workspace,
}

impl Section {
    const ALL: [Self; 5] = [
        Self::Sound,
        Self::Network,
        Self::Power,
        Self::Screensaver,
        Self::Workspace,
    ];
    const DEFAULT_ORDER: [Self; 5] = [
        Self::Power,
        Self::Sound,
        Self::Network,
        Self::Workspace,
        Self::Screensaver,
    ];

    fn index(self) -> usize {
        self as usize
    }

    fn pin_id(self) -> &'static str {
        match self {
            Self::Power => "power",
            Self::Sound => "sound",
            Self::Network => "network",
            Self::Screensaver => "screensaver",
            Self::Workspace => "workspace",
        }
    }

    fn compact_height(self) -> f32 {
        match self {
            Self::Sound => 76.,
            Self::Network => 42.,
            Self::Power => 125.,
            Self::Screensaver => 42.,
            Self::Workspace => 42.,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Sound => "Sound",
            Self::Network => "Network",
            Self::Power => "Power",
            Self::Screensaver => "Screensaver",
            Self::Workspace => "Workspace",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum SoundFocus {
    #[default]
    Volume,
    Mute,
    Output,
    Microphone,
    None,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum SaverFocus {
    #[default]
    Status,
    Shader,
    Palette,
    None,
}

#[derive(Clone, Copy, Default, Deserialize)]
#[serde(default)]
struct FocusConfig {
    power: PowerFocus,
    sound: SoundFocus,
    network: NetworkFocus,
    screensaver: SaverFocus,
}

fn focus_choice(key: &str, label: &str, choices: &[(&str, &str)]) -> ConfigField {
    ConfigField {
        key: format!("focus.{key}"),
        label: format!("{label} header readout"),
        description: format!("What to show on the right of the {label} card title."),
        field_type: ConfigFieldType::LabeledChoice {
            default: choices[0].0.into(),
            options: choices.iter().map(|(key, _)| (*key).into()).collect(),
            labels: choices.iter().map(|(_, name)| (*name).into()).collect(),
        },
    }
}

#[derive(Deserialize)]
#[serde(default)]
pub struct QuickControlsConfig {
    sound: crate::sound::SoundConfig,
    network: crate::network::NetworkConfig,
    power: crate::power::PowerConfig,
    hyprcube_command: String,
    energy_rate_per_kwh: Option<f64>,
    focus: FocusConfig,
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
            energy_rate_per_kwh: None,
            focus: FocusConfig::default(),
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

fn load_order(path: Option<&Path>) -> [Section; 5] {
    let saved = path
        .filter(|p| fs::metadata(p).is_ok_and(|m| m.is_file() && m.len() <= 256))
        .and_then(|p| fs::read(p).ok())
        .and_then(|data| serde_json::from_slice::<Vec<Section>>(&data).ok())
        .and_then(|mut entries| {
            if entries.len() == 3 && !entries.contains(&Section::Screensaver) {
                entries.push(Section::Screensaver);
            }
            if entries.len() == 4 && !entries.contains(&Section::Workspace) {
                let index = entries
                    .iter()
                    .position(|section| *section == Section::Screensaver)?;
                entries.insert(index, Section::Workspace);
            }
            <[Section; 5]>::try_from(entries).ok()
        });
    saved
        .filter(|order| Section::ALL.iter().all(|entry| order.contains(entry)))
        .unwrap_or(Section::DEFAULT_ORDER)
}

fn save_order(path: &Path, order: &[Section; 5]) -> io::Result<()> {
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

type LiveNetwork = Arc<Mutex<Option<(NetworkSummary, Box<dyn PopupContent>)>>>;

fn executable(path: &Path) -> bool {
    path.is_absolute()
        && fs::metadata(path)
            .is_ok_and(|file| file.is_file() && file.permissions().mode() & 0o111 != 0)
}

fn find_saver() -> Option<PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&path)
        .filter(|directory| directory.is_absolute())
        .map(|directory| directory.join("hyprsaver"))
        .chain(
            std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/bin/hyprsaver")),
        )
        .find(|path| executable(path))
}

fn saver_readout(focus: SaverFocus) -> Option<String> {
    let (key, label) = match focus {
        SaverFocus::None => return None,
        SaverFocus::Status => return Some("HyprSaver".into()),
        SaverFocus::Shader => ("shader", "Shader"),
        SaverFocus::Palette => ("palette", "Palette"),
    };
    let cfg = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|path| Path::new(path).is_absolute())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))
        .map(|path| path.join("hypr/hyprsaver.toml"))
        .filter(|path| fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() <= 65_536))
        .and_then(|path| fs::read_to_string(path).ok())
        .and_then(|text| text.parse::<toml::Value>().ok());
    let value = cfg
        .as_ref()
        .and_then(|value| value.get("general"))
        .and_then(|value| value.get(key))
        .and_then(toml::Value::as_str)
        .filter(|value| !value.trim().is_empty() && !value.chars().any(char::is_control));
    Some(match value {
        Some("cycle") => format!("{label}: Cycle"),
        Some(value) => format!("{label}: {value}"),
        None => format!("{label} unavailable"),
    })
}

fn audio_focus_label(sound: &SoundPopup, focus: SoundFocus) -> Option<String> {
    let level = |(volume, muted)| {
        if muted {
            "Muted".into()
        } else {
            format!("{volume}%")
        }
    };
    match focus {
        SoundFocus::None => None,
        SoundFocus::Volume => Some(
            sound
                .focus_volume()
                .map_or_else(|| "Output unavailable".into(), level),
        ),
        SoundFocus::Mute => Some(
            sound
                .focus_volume()
                .map_or("Output unavailable", |(_, muted)| {
                    if muted { "Muted" } else { "Unmuted" }
                })
                .into(),
        ),
        SoundFocus::Output => Some(sound.focus_output().unwrap_or("Output unavailable").into()),
        SoundFocus::Microphone => Some(sound.focus_microphone().map_or_else(
            || "Mic unavailable".into(),
            |value| format!("Mic: {}", level(value)),
        )),
    }
}

fn heading_areas(header: Rect, label_width: f32) -> (Rect, Rect) {
    let left = header.x + 50.;
    let right = header.x + header.width - 75.;
    let y = header.y + 4.;
    let width = label_width.min((right - left).max(0.));
    let context_x = (left + width + 12.).min(right).max(left);
    (
        Rect::new(left, y, width, 28.),
        Rect::new(context_x, y, (right - context_x).max(0.), 28.),
    )
}

fn render_focus_text(canvas: &mut Pixmap, theme: &ThemeContext, area: Rect, value: &str) {
    if area.width < 21. {
        return;
    }
    let font = &theme.fonts.family;
    let size = 12.;
    let measured = draw::measure_text_line(value, font, size).ceil() + 1.;
    if measured <= area.width {
        let x = area.x + area.width - measured;
        draw::draw_text(
            canvas,
            value,
            Rect::new(x, area.y, measured, area.height),
            font,
            size,
            theme.colors.drawer.foreground,
        );
    } else {
        draw::draw_text_ellipsis(
            canvas,
            value,
            area,
            font,
            size,
            theme.colors.drawer.foreground,
        );
    }
}

fn draw_saver_icon(canvas: &mut Pixmap, icon: Rect, cyan: [u8; 4]) {
    let screen = Rect::new(icon.x + 1., icon.y + 3., icon.width - 2., icon.height - 8.);
    draw::stroke_rounded_rect(canvas, screen, cyan, 2.5, 1.7);
    draw::draw_line(
        canvas,
        Point::new(icon.center().x - 5., icon.y + icon.height - 2.),
        Point::new(icon.center().x + 5., icon.y + icon.height - 2.),
        cyan,
        1.7,
    );
    let c = screen.center();
    draw::draw_line(
        canvas,
        Point::new(c.x - 3., c.y),
        Point::new(c.x + 3., c.y),
        cyan,
        1.2,
    );
    draw::draw_line(
        canvas,
        Point::new(c.x, c.y - 3.),
        Point::new(c.x, c.y + 3.),
        cyan,
        1.2,
    );
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SaverChoice {
    Shader,
    Palette,
}

struct SaverPreview {
    command: String,
    helper: PathBuf,
    hover: Option<Point>,
    stream: SaverStream,
    catalog: Option<SaverCatalog>,
    catalog_request: Option<std::sync::mpsc::Receiver<Option<SaverCatalog>>>,
    requested: bool,
    menu: Option<(SaverChoice, usize)>,
}

impl SaverPreview {
    fn preview_area(bounds: Rect) -> Rect {
        let side = (bounds.width - 184.).clamp(0., 128.);
        Rect::new(bounds.x + 8., bounds.y + 8., side, side)
    }

    fn details(bounds: Rect) -> Rect {
        let preview = Self::preview_area(bounds);
        let x = if preview.width >= 48. {
            preview.x + preview.width + 12.
        } else {
            bounds.x + 8.
        };
        Rect::new(
            x,
            bounds.y + 4.,
            (bounds.x + bounds.width - x - 8.).max(0.),
            178.,
        )
    }

    fn row(bounds: Rect, field: SaverChoice) -> [Rect; 3] {
        let detail = Self::details(bounds);
        let y = detail.y
            + if field == SaverChoice::Shader {
                43.
            } else {
                89.
            };
        let step = 30_f32.min((detail.width / 4.).max(0.));
        [
            Rect::new(detail.x, y, step, 27.),
            Rect::new(
                detail.x + step + 5.,
                y,
                (detail.width - 2. * step - 10.).max(0.),
                27.,
            ),
            Rect::new(detail.x + detail.width - step, y, step, 27.),
        ]
    }

    fn button(bounds: Rect, edit: bool) -> Rect {
        let detail = Self::details(bounds);
        let width = ((detail.width - 6.) / 2.).max(0.);
        Rect::new(
            detail.x + if edit { width + 6. } else { 0. },
            detail.y + 122.,
            width,
            30.,
        )
    }

    fn items(&self, field: SaverChoice) -> Option<(&[String], &str)> {
        let catalog = self.catalog.as_ref()?;
        Some(match field {
            SaverChoice::Shader => (&catalog.shaders, &catalog.shader),
            SaverChoice::Palette => (&catalog.palettes, &catalog.palette),
        })
    }

    fn select(&mut self, field: SaverChoice, index: usize) {
        let Some(catalog) = self.catalog.as_mut() else {
            return;
        };
        let (items, selected) = match field {
            SaverChoice::Shader => (&catalog.shaders, &mut catalog.shader),
            SaverChoice::Palette => (&catalog.palettes, &mut catalog.palette),
        };
        if let Some(value) = items.get(index)
            && value != selected
        {
            selected.clone_from(value);
            self.stream.select(&catalog.shader, &catalog.palette);
        }
    }

    fn menu_area(bounds: Rect) -> Rect {
        let detail = Self::details(bounds);
        Rect::new(detail.x, detail.y + 42., detail.width, 122.)
    }

    fn menu_item(bounds: Rect, row: usize) -> Rect {
        let menu = Self::menu_area(bounds);
        Rect::new(
            menu.x + 3.,
            menu.y + 3. + row as f32 * 23.,
            menu.width - 6.,
            22.,
        )
    }

    fn paint_button(
        &self,
        canvas: &mut Pixmap,
        theme: &ThemeContext,
        rect: Rect,
        label: &str,
        role: draw::ControlRole,
    ) {
        if rect.width < 1. {
            return;
        }
        let ink = draw::paint_control(
            canvas,
            rect,
            theme,
            role,
            self.hover.is_some_and(|point| rect.contains(point)),
            false,
        );
        draw::draw_text_ellipsis(
            canvas,
            label,
            rect.inset(0., 9., 0., 9.),
            &theme.fonts.family,
            13.,
            ink,
        );
    }

    fn paint_arrow(
        &self,
        canvas: &mut Pixmap,
        theme: &ThemeContext,
        rect: Rect,
        next: bool,
        enabled: bool,
    ) {
        self.paint_button(canvas, theme, rect, "", secondary_when(enabled));
        let p = &theme.colors.drawer;
        let color = if enabled { p.foreground } else { p.muted };
        let c = rect.center();
        let d = if next { 1. } else { -1. };
        let tip = Point::new(c.x + 3. * d, c.y);
        for top in [-4.5, 4.5] {
            draw::draw_line(canvas, Point::new(c.x - 2. * d, c.y + top), tip, color, 1.7);
        }
    }

    fn animating(&self) -> bool {
        self.catalog_request.is_some()
            || !self.requested
            || !matches!(self.stream.state(), StreamState::Unavailable)
    }

    fn close(&mut self) {
        self.menu = None;
        self.hover = None;
        self.stream.stop();
        self.catalog_request = None;
        self.requested = false;
        // Keep the transient choice while this drawer exists, even after collapse.
    }
}

fn secondary_when(enabled: bool) -> draw::ControlRole {
    if enabled {
        draw::ControlRole::Secondary
    } else {
        draw::ControlRole::Disabled
    }
}

impl PopupContent for SaverPreview {
    fn desired_size(&self, _: &ThemeContext) -> Size {
        Size::new(260., 174.)
    }

    fn render(&self, canvas: &mut Pixmap, theme: &ThemeContext, bounds: Rect) {
        let p = &theme.colors.drawer;
        let font = &theme.fonts.family;
        let preview = Self::preview_area(bounds);
        let detail = Self::details(bounds);
        let title = match self.stream.state() {
            StreamState::Starting => "Starting live preview…",
            StreamState::Live(_) => "Live preview",
            StreamState::Unavailable => "Live preview unavailable",
        };
        if preview.width >= 48. {
            draw::fill_rounded_rect(canvas, preview, p.background, 4.);
            if let StreamState::Live(frame) = self.stream.state() {
                draw::draw_image(canvas, frame, preview.inset(2., 2., 2., 2.), 1.);
            } else {
                draw_saver_icon(
                    canvas,
                    preview.inset(
                        preview.width * 0.36,
                        preview.height * 0.36,
                        preview.width * 0.36,
                        preview.height * 0.36,
                    ),
                    p.muted,
                );
            }
            draw::stroke_rounded_rect(canvas, preview, p.separator, 4., 1.);
        }
        draw::draw_text_ellipsis(
            canvas,
            title,
            Rect::new(detail.x, detail.y, detail.width, 24.),
            font,
            14.,
            p.accent,
        );
        for (field, label) in [
            (SaverChoice::Shader, "Shader"),
            (SaverChoice::Palette, "Palette"),
        ] {
            let row = Self::row(bounds, field);
            let state = self.items(field);
            draw::draw_text_ellipsis(
                canvas,
                label,
                Rect::new(row[0].x, row[0].y - 17., detail.width, 16.),
                font,
                12.,
                p.accent,
            );
            self.paint_arrow(
                canvas,
                theme,
                row[0],
                false,
                state.is_some_and(|(items, _)| items.len() > 1),
            );
            self.paint_button(
                canvas,
                theme,
                row[1],
                state.map_or("—", |(_, selected)| selected),
                secondary_when(state.is_some()),
            );
            self.paint_arrow(
                canvas,
                theme,
                row[2],
                true,
                state.is_some_and(|(items, _)| items.len() > 1),
            );
        }
        for (edit, label, enabled) in [
            (false, "Preview", self.catalog.is_some()),
            (true, "Edit", true),
        ] {
            let rect = Self::button(bounds, edit);
            let role = if !edit && enabled {
                draw::ControlRole::Primary
            } else {
                secondary_when(enabled)
            };
            let ink = draw::paint_control(
                canvas,
                rect,
                theme,
                role,
                self.hover.is_some_and(|point| rect.contains(point)),
                false,
            );
            if rect.width > 24. {
                draw::draw_text_centered(canvas, label, rect, font, 13., ink);
            }
        }
        if let Some((field, offset)) = self.menu
            && let Some((items, selected)) = self.items(field)
        {
            let menu = Self::menu_area(bounds);
            draw::fill_rounded_rect(canvas, menu, p.background, 6.);
            draw::stroke_rounded_rect(canvas, menu, p.accent, 6., 1.);
            for (i, name) in items.iter().skip(offset).take(4).enumerate() {
                let rect = Self::menu_item(bounds, i);
                self.paint_button(
                    canvas,
                    theme,
                    rect,
                    name,
                    if name == selected {
                        draw::ControlRole::Selected
                    } else {
                        draw::ControlRole::Secondary
                    },
                );
            }
            if items.len() > 4 {
                let rect = Self::menu_item(bounds, 4);
                let half = rect.width / 2.;
                self.paint_button(
                    canvas,
                    theme,
                    Rect::new(rect.x, rect.y, half, rect.height),
                    "‹ Prev",
                    secondary_when(offset > 0),
                );
                self.paint_button(
                    canvas,
                    theme,
                    Rect::new(rect.x + half, rect.y, half, rect.height),
                    "Next ›",
                    secondary_when(offset + 4 < items.len()),
                );
            }
        }
    }

    fn handle_event(&mut self, event: &InputEvent, bounds: Rect) -> PopupEventResult {
        match *event {
            InputEvent::MouseMove { x, y } => {
                self.hover = Some(Point::new(x, y));
                PopupEventResult::Handled
            }
            InputEvent::MousePress {
                x,
                y,
                button: MouseButton::Left,
            } => {
                let point = Point::new(x, y);
                if let Some((field, offset)) = self.menu.take() {
                    let (items, _) = self.items(field).expect("open menu has catalog");
                    if let Some(index) =
                        (0..4).find(|&i| Self::menu_item(bounds, i).contains(point))
                    {
                        self.select(field, offset + index);
                    } else {
                        let rect = Self::menu_item(bounds, 4);
                        if rect.contains(point) && items.len() > 4 {
                            let page = if x < rect.center().x {
                                offset.saturating_sub(4)
                            } else if offset + 4 < items.len() {
                                offset + 4
                            } else {
                                offset
                            };
                            self.menu = Some((field, page));
                        }
                    }
                    return PopupEventResult::Handled;
                }
                for field in [SaverChoice::Shader, SaverChoice::Palette] {
                    let row = Self::row(bounds, field);
                    if let Some(index) = row.iter().position(|r| r.contains(point)) {
                        if let Some((items, selected)) = self.items(field) {
                            let current =
                                items.iter().position(|item| item == selected).unwrap_or(0);
                            match index {
                                0 => self.select(field, (current + items.len() - 1) % items.len()),
                                1 => self.menu = Some((field, current / 4 * 4)),
                                _ => self.select(field, (current + 1) % items.len()),
                            }
                        }
                        return PopupEventResult::Handled;
                    }
                }
                for edit in [false, true] {
                    if Self::button(bounds, edit).contains(point) {
                        if !edit && self.catalog.is_none() {
                            return PopupEventResult::Handled;
                        }
                        let mut args = vec![
                            if edit {
                                "--preview"
                            } else {
                                "preview-fullscreen"
                            }
                            .into(),
                        ];
                        if let Some(catalog) = &self.catalog {
                            args.extend([
                                "--shader".into(),
                                catalog.shader.clone(),
                                "--palette".into(),
                                catalog.palette.clone(),
                            ]);
                        }
                        let command = if edit {
                            self.command.clone()
                        } else {
                            self.helper.to_string_lossy().into_owned()
                        };
                        return PopupEventResult::Action(Action::Exec { command, args });
                    }
                }
                PopupEventResult::Ignored
            }
            _ => PopupEventResult::Ignored,
        }
    }

    fn pointer_left(&mut self) -> bool {
        self.hover.take().is_some()
    }

    fn update(&mut self) -> bool {
        let mut dirty = false;
        if self.catalog.is_none() && !self.requested {
            self.requested = true;
            self.catalog_request = Some(SaverCatalog::read(self.helper.clone()));
        }
        if let Some(receiver) = &self.catalog_request {
            match receiver.try_recv() {
                Ok(Some(catalog)) => {
                    self.stream.select(&catalog.shader, &catalog.palette);
                    self.catalog = Some(catalog);
                    self.catalog_request = None;
                    dirty = true;
                }
                Ok(None) | Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.catalog_request = None;
                    dirty = true;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => return false,
            }
        }
        self.stream.update() | dirty
    }
}

pub struct QuickControls {
    sound: SoundModule,
    network: NetworkModule,
    power: PowerModule,
    live_network: LiveNetwork,
    hyprcube_command: String,
    saver_command: Option<PathBuf>,
    energy_rate_per_kwh: Option<f64>,
    focus: FocusConfig,
}

impl QuickControls {
    pub fn new(config: QuickControlsConfig) -> Self {
        Self {
            sound: SoundModule::new(config.sound),
            network: NetworkModule::new(config.network),
            power: PowerModule::new(config.power),
            live_network: Arc::default(),
            hyprcube_command: config.hyprcube_command,
            saver_command: find_saver(),
            energy_rate_per_kwh: config.energy_rate_per_kwh,
            focus: config.focus,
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
        crate::workspace_defaults::refresh();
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
            }, ConfigField {
                key: "energy_rate_per_kwh".into(),
                label: "GPU energy price (USD/kWh)".into(),
                description: "Optional rate for projecting GPU-only cost at the measured draw. Zero hides the cost.".into(),
                field_type: ConfigFieldType::Float {
                    default: 0.,
                    min: Some(0.),
                    max: None,
                },
            },
            focus_choice("power", "Power", &[
                ("profile", "Active profile"), ("gpu_watts", "GPU watts"),
                ("gpu_busy", "GPU utilization"), ("none", "Hidden"),
            ]),
            focus_choice("sound", "Sound", &[
                ("volume", "Output volume / mute"), ("mute", "Mute status"),
                ("output", "Output device"), ("microphone", "Microphone level / mute"),
                ("none", "Hidden"),
            ]),
            focus_choice("network", "Network", &[
                ("throughput", "Upload and download"), ("upload", "Upload"),
                ("download", "Download"), ("interface", "Interface"),
                ("ip", "IP address"), ("none", "Hidden"),
            ]),
            focus_choice("screensaver", "Screensaver", &[
                ("status", "Screensaver provider"), ("shader", "Configured shader"),
                ("palette", "Configured palette"), ("none", "Hidden"),
            ]),
            ],
        }
    }

    fn has_popup(&self) -> bool {
        true
    }

    fn popup_group(&self) -> Option<&str> {
        Some(ID)
    }

    fn popup_can_retarget(&self) -> bool {
        true
    }

    fn popup_content(&self) -> Option<Box<dyn PopupContent>> {
        Some(Box::new(
            ControlsDrawer::new(
                (
                    self.sound.popup_content()?,
                    self.network.popup_content()?,
                    self.power.popup().with_profiles(self.energy_rate_per_kwh),
                ),
                Arc::clone(&self.live_network),
                self.sound.popup(),
                self.network.compact_snapshot(),
                self.power.popup(),
                state_file(),
            )
            .with_hyprcube(self.hyprcube_command.clone())
            .with_saver(self.saver_command.as_deref())
            .with_focus(self.focus)
            .with_workspace()
            .with_pins(),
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

#[derive(Clone, Copy, PartialEq, Eq)]
enum HeaderButton {
    Edit,
    Gear,
}

enum DetailChild {
    Other(Box<dyn PopupContent>),
    Power(Box<PowerPopup>),
    Saver(Box<SaverPreview>),
}

impl DetailChild {
    fn popup(&self) -> &dyn PopupContent {
        match self {
            Self::Other(popup) => popup.as_ref(),
            Self::Power(popup) => popup.as_ref(),
            Self::Saver(popup) => popup.as_ref(),
        }
    }

    fn popup_mut(&mut self) -> &mut dyn PopupContent {
        match self {
            Self::Other(popup) => popup.as_mut(),
            Self::Power(popup) => popup.as_mut(),
            Self::Saver(popup) => popup.as_mut(),
        }
    }
}

// One static drawer raster at most; keep high-DPI and clipped layouts on the
// ordinary renderer if their geometry cannot be copied exactly.
const MAX_CACHED_DRAWER_BYTES: usize = 8 * 1024 * 1024;

struct SaverRaster {
    pixels: Pixmap,
    thumbnail: Rect,
    thumbnail_origin: (usize, usize),
    child_scratch: Pixmap,
    geometry: [u32; 5],
    theme: String,
}

fn saver_raster_geometry(bounds: Rect, scale: f32) -> [u32; 5] {
    [
        bounds.x.to_bits(),
        bounds.y.to_bits(),
        bounds.width.to_bits(),
        bounds.height.to_bits(),
        scale.to_bits(),
    ]
}

fn saver_raster_theme(theme: &ThemeContext) -> String {
    format!(
        "{:?}{:?}{:?}{:?}{}{:.4}",
        theme.colors,
        theme.fonts,
        theme.padding,
        theme.module_styles,
        theme.border_radius,
        theme.opacity
    )
}

struct ControlsDrawer {
    order: [Section; 5],
    expanded: [bool; 5],
    children: [Option<DetailChild>; 5],
    live_network: LiveNetwork,
    compact_sound: SoundPopup,
    network_summary: NetworkSummary,
    compact_power: PowerPopup,
    editing: bool,
    drag: Option<Drag>,
    child_grab: Option<Section>,
    hover: Option<Section>,
    header_hover: Option<HeaderButton>,
    power_hover: Option<usize>,
    pins: [bool; 5],
    pin_hover: Option<Section>,
    launch_focus: std::cell::Cell<Option<Section>>,
    initial_section: Option<Section>,
    scroll: std::cell::Cell<f32>,
    layout: RefCell<Vec<CardLayout>>,
    limit: RefCell<f32>,
    alert: bool,
    path: Option<PathBuf>,
    hyprcube_command: String,
    focus: FocusConfig,
    saver_readout: Option<String>,
    workspace_heading: Option<(String, String)>,
    saver_raster: RefCell<Option<SaverRaster>>,
    saver_frame_only: std::cell::Cell<bool>,
}

impl ControlsDrawer {
    fn new(
        children: (Box<dyn PopupContent>, Box<dyn PopupContent>, PowerPopup),
        live_network: LiveNetwork,
        compact_sound: SoundPopup,
        network_summary: NetworkSummary,
        compact_power: PowerPopup,
        path: Option<PathBuf>,
    ) -> Self {
        let (sound, network, power) = children;
        Self {
            order: load_order(path.as_deref()),
            expanded: [false; 5],
            children: [
                Some(DetailChild::Other(sound)),
                Some(DetailChild::Other(network)),
                Some(DetailChild::Power(Box::new(power))),
                None,
                None,
            ],
            live_network,
            compact_sound,
            network_summary,
            compact_power,
            editing: false,
            drag: None,
            child_grab: None,
            hover: None,
            header_hover: None,
            power_hover: None,
            pins: [false; 5],
            pin_hover: None,
            launch_focus: std::cell::Cell::new(None),
            initial_section: None,
            scroll: std::cell::Cell::new(0.),
            layout: RefCell::default(),
            limit: RefCell::default(),
            alert: false,
            path,
            hyprcube_command: crate::hyprcube::HyprcubeConfig::default().command,
            focus: FocusConfig::default(),
            saver_readout: None,
            workspace_heading: None,
            saver_raster: RefCell::new(None),
            saver_frame_only: std::cell::Cell::new(false),
        }
    }

    fn with_workspace(mut self) -> Self {
        self.workspace_heading = Some(crate::workspace_defaults::heading());
        self.children[Section::Workspace.index()] = Some(DetailChild::Other(Box::new(
            crate::workspace_defaults::WorkspaceDefaults::new(),
        )));
        self
    }

    fn with_pins(mut self) -> Self {
        self.pins = Section::ALL.map(|section| crate::widget_tray::is_pinned(section.pin_id()));
        if let Some(target) = crate::widget_tray::take_focus()
            && let Some(section) = Section::ALL
                .into_iter()
                .find(|section| section.pin_id() == target)
            && self.children[section.index()].is_some()
        {
            self.expanded[section.index()] = true;
            self.launch_focus.set(Some(section));
            self.initial_section = Some(section);
        }
        self
    }

    fn pin_rect(h: Rect) -> Rect {
        Rect::new(h.x + h.width - 71., h.y + 4., 28., 28.)
    }

    fn pin_at(&self, x: f32, y: f32) -> Option<Section> {
        if self.editing || y < HEADER {
            return None;
        }
        let p = Point::new(x, y - HEADER);
        self.layout
            .borrow()
            .iter()
            .find(|row| Self::pin_rect(row.header).contains(p))
            .map(|row| row.section)
    }

    fn paint_pin(&self, list: &mut Pixmap, theme: &ThemeContext, section: Section, h: Rect) {
        let rect = Self::pin_rect(h);
        let pinned = self.pins[section.index()];
        let hovered = self.pin_hover == Some(section);
        if hovered {
            draw::paint_hover(list, rect, theme, 5.);
        }
        let p = &theme.colors.drawer;
        let color = if pinned || hovered { p.accent } else { p.muted };
        let c = rect.center();
        let points = [
            (-5., -7.),
            (5., -7.),
            (3., -5.),
            (3., -1.),
            (6., 2.),
            (-6., 2.),
            (-3., -1.),
            (-3., -5.),
            (-5., -7.),
        ];
        for pair in points.windows(2) {
            draw::draw_line(
                list,
                Point::new(c.x + pair[0].0, c.y + pair[0].1),
                Point::new(c.x + pair[1].0, c.y + pair[1].1),
                color,
                1.35,
            );
        }
        draw::draw_line(
            list,
            Point::new(c.x, c.y + 2.),
            Point::new(c.x, c.y + 7.),
            color,
            1.35,
        );
        if pinned {
            draw::fill_circle(list, Point::new(c.x, c.y - 3.), 1.9, color);
        }
    }

    fn invalidate_saver_raster(&self) {
        self.saver_frame_only.set(false);
        self.saver_raster.borrow_mut().take();
    }

    fn current_saver_frame(&self) -> Option<&image::RgbaImage> {
        let Some(DetailChild::Saver(saver)) = &self.children[Section::Screensaver.index()] else {
            return None;
        };
        match saver.stream.state() {
            StreamState::Live(frame) => Some(frame.as_ref()),
            _ => None,
        }
    }

    fn paint_saver_frame_only(
        &self,
        canvas: &mut Pixmap,
        theme: &ThemeContext,
        bounds: Rect,
        scale: f32,
    ) -> bool {
        if !self.saver_frame_only.replace(false) {
            return false;
        }
        let mut raster = self.saver_raster.borrow_mut();
        let (Some(raster), Some(frame)) = (raster.as_mut(), self.current_saver_frame()) else {
            return false;
        };
        if raster.geometry != saver_raster_geometry(bounds, scale)
            || raster.pixels.width() != canvas.width()
            || raster.pixels.height() != canvas.height()
            || raster.theme != saver_raster_theme(theme)
            || !frame
                .as_raw()
                .as_chunks::<4>()
                .0
                .iter()
                .all(|px| px[3] == 255)
        {
            return false;
        }
        // Resample at the same child-local coordinates as a full render
        // (floating-point interpolation can differ at global coordinates).
        let local = raster.thumbnail;
        let x = (local.x * scale) as usize;
        let y = (local.y * scale) as usize;
        let width = (local.width * scale) as usize;
        let height = (local.height * scale) as usize;
        let stride = raster.child_scratch.width() as usize * 4;
        draw::draw_image(&mut raster.child_scratch, frame, local, 1.);
        canvas.data_mut().copy_from_slice(raster.pixels.data());
        let (ox, oy) = raster.thumbnail_origin;
        let row_bytes = canvas.width() as usize * 4;
        let dest = canvas.data_mut();
        for row in y..y + height {
            let start = (oy + row) * row_bytes + (ox + x) * 4;
            let src = row * stride + x * 4;
            dest[start..start + width * 4]
                .copy_from_slice(&raster.child_scratch.data()[src..src + width * 4]);
        }
        true
    }

    fn cache_saver_raster(
        &self,
        canvas: &Pixmap,
        theme: &ThemeContext,
        bounds: Rect,
        scale: f32,
        rows: &[CardLayout],
    ) {
        self.saver_raster.borrow_mut().take();
        if self.editing
            || self.current_saver_frame().is_none()
            || canvas.data().len() > MAX_CACHED_DRAWER_BYTES
            || !(1. ..=3.).contains(&scale)
            || scale.fract() != 0.
        {
            return;
        }
        let Some(body) = rows
            .iter()
            .find(|row| row.section == Section::Screensaver)
            .and_then(|row| row.body)
        else {
            return;
        };
        let area =
            SaverPreview::preview_area(Rect::new(body.x, HEADER + body.y, body.width, body.height));
        if area.width < 48.
            || area.x < 0.
            || area.y < HEADER
            || area.x + area.width > bounds.width
            || area.y + area.height > bounds.height
            || (body.x * scale).fract() != 0.
            || (body.y * scale).fract() != 0.
        {
            return;
        }
        let child_width = (body.width * scale).ceil() as u32;
        let child_height = (body.height * scale).ceil() as u32;
        if canvas.data().len() + child_width as usize * child_height as usize * 4
            > MAX_CACHED_DRAWER_BYTES
        {
            return;
        }
        let Some(child_scratch) = Pixmap::new(child_width, child_height) else {
            return;
        };
        *self.saver_raster.borrow_mut() = Some(SaverRaster {
            pixels: canvas.clone(),
            child_scratch,
            thumbnail: SaverPreview::preview_area(Rect::new(0., 0., body.width, body.height))
                .inset(2., 2., 2., 2.),
            thumbnail_origin: (
                (body.x * scale) as usize,
                ((HEADER + body.y) * scale) as usize,
            ),
            geometry: saver_raster_geometry(bounds, scale),
            theme: saver_raster_theme(theme),
        });
    }

    fn close_saver(&mut self) {
        if let Some(DetailChild::Saver(saver)) = &mut self.children[Section::Screensaver.index()] {
            saver.close();
        }
    }

    fn with_hyprcube(mut self, command: String) -> Self {
        self.hyprcube_command = command;
        self
    }

    fn with_saver(mut self, command: Option<&Path>) -> Self {
        if let Some(command) = command
            && let Some(full) = command.to_str()
        {
            let helper = std::env::var_os("HOME")
                .map(|home| PathBuf::from(home).join(".local/libexec/hyprdeck/hyprsaver-preview"))
                .filter(|path| executable(path))
                .unwrap_or_else(|| command.to_owned());
            self.children[Section::Screensaver.index()] =
                Some(DetailChild::Saver(Box::new(SaverPreview {
                    command: full.into(),
                    hover: None,
                    stream: SaverStream::new(helper.clone()),
                    helper,
                    catalog: None,
                    catalog_request: None,
                    requested: false,
                    menu: None,
                })));
        }
        self
    }

    fn with_focus(mut self, focus: FocusConfig) -> Self {
        self.focus = focus;
        if self.children[Section::Screensaver.index()].is_some() {
            self.saver_readout = saver_readout(focus.screensaver);
        }
        self
    }

    fn power_details(&self) -> Option<&PowerPopup> {
        match self.children[Section::Power.index()].as_ref()? {
            DetailChild::Power(popup) => Some(popup.as_ref()),
            _ => None,
        }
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

    fn paint_header_icon(
        theme: &ThemeContext,
        canvas: &mut Pixmap,
        button: Rect,
        icon: HeaderIcon,
        selected: bool,
        hovered: bool,
    ) {
        let ink = draw::paint_control(
            canvas,
            button,
            theme,
            if selected {
                draw::ControlRole::Selected
            } else {
                draw::ControlRole::Secondary
            },
            hovered,
            false,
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
                    paint.set_color_rgba8(ink[0], ink[1], ink[2], ink[3]);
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
                    paint.set_color_rgba8(ink[0], ink[1], ink[2], ink[3]);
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
                    if selected {
                        theme.colors.drawer.selection
                    } else {
                        crate::render_utils::dim_color(theme.colors.drawer.surface, 235. / 255.)
                    },
                    3.,
                );
                draw::stroke_rounded_rect(canvas, body, ink, 3., 2.2);
                draw::fill_circle(canvas, Point::new(center.x, center.y + 6.5), 2., ink);
            }
        }
    }

    fn layout(&self, theme: &ThemeContext, bounds: Rect) -> Vec<CardLayout> {
        let width = (bounds.width - 2. * MARGIN).max(0.);
        let mut y = MARGIN;
        let rows: Vec<_> = self
            .order
            .iter()
            .filter_map(|&section| {
                let child = self.children[section.index()].as_ref()?;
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
                        child.popup().desired_size(theme).height,
                    )
                });
                y += height + body.map_or(0., |r| r.height + 8.) + GAP;
                Some(CardLayout {
                    section,
                    header,
                    body,
                })
            })
            .collect();
        let limit = (y + MARGIN - GAP - (bounds.height - HEADER)).max(0.);
        *self.limit.borrow_mut() = limit;
        if let Some(section) = self.launch_focus.take()
            && let Some(row) = rows.iter().find(|row| row.section == section)
        {
            self.scroll.set((row.header.y - MARGIN).clamp(0., limit));
        }
        let offset = self.scroll.get().min(limit);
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

    fn card_at(&self, bounds: Rect, x: f32, y: f32) -> Option<Section> {
        if y < HEADER || y >= bounds.height {
            return None;
        }
        let point = Point::new(x, y - HEADER);
        self.layout
            .borrow()
            .iter()
            .find(|row| {
                let h = row.header;
                let bottom = row.body.map_or(h.y + h.height, |r| r.y + r.height + 8.);
                Rect::new(h.x, h.y, h.width, bottom - h.y).contains(point)
            })
            .map(|row| row.section)
    }

    fn compact_icon(h: Rect) -> Rect {
        Rect::new(h.x + 12., h.y + 6., 24., 24.)
    }

    fn compact_slider(&self, h: Rect) -> Rect {
        let reserve = if self.compact_sound_needs_label() {
            124.
        } else {
            64.
        };
        Rect::new(h.x + 50., h.y + 42., (h.width - reserve).max(1.), 26.)
    }

    fn compact_sound_needs_label(&self) -> bool {
        !matches!(self.focus.sound, SoundFocus::Volume)
    }

    fn power_grid(h: Rect) -> Rect {
        Rect::new(h.x + 14., h.y + 43., (h.width - 28.).max(0.), 70.)
    }

    fn power_hover_at(&self, x: f32, y: f32) -> Option<usize> {
        if self.editing || y < HEADER {
            return None;
        }
        let h = self
            .layout
            .borrow()
            .iter()
            .find(|row| row.section == Section::Power)?
            .header;
        self.compact_power
            .grid_index(Point::new(x, y - HEADER), Self::power_grid(h))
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
                let slider = self.compact_slider(h);
                let response =
                    self.compact_sound
                        .handle_compact(&local, Self::compact_icon(h), slider);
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
        let label = if row.section == Section::Workspace {
            self.workspace_heading
                .as_ref()
                .map_or(row.section.label(), |heading| heading.0.as_str())
        } else {
            row.section.label()
        };
        let title_width = draw::measure_text_line(label, font, 17.).ceil() + 2.;
        let (title, focus) = heading_areas(h, title_width);
        let icon = Self::compact_icon(h);
        if title.width >= title_width {
            draw::draw_text(list, label, title, font, 17., theme.colors.drawer.accent);
        } else {
            draw::draw_text_ellipsis(list, label, title, font, 17., theme.colors.drawer.accent);
        }
        match row.section {
            Section::Sound => {
                let slider = self.compact_slider(h);
                self.compact_sound.render_compact(
                    list,
                    theme,
                    icon,
                    slider,
                    self.compact_sound_needs_label().then_some(Rect::new(
                        slider.x + slider.width + 4.,
                        slider.y,
                        55.,
                        slider.height,
                    )),
                );
                if let Some(value) = audio_focus_label(&self.compact_sound, self.focus.sound) {
                    render_focus_text(list, theme, focus, &value);
                }
            }
            Section::Network => {
                self.network_summary.render_icon(list, icon);
                if focus.width >= 21. {
                    self.network_summary
                        .render_focus(list, theme, focus, self.focus.network);
                }
            }
            Section::Power => {
                draw::draw_power_icon(list, icon, theme.colors.drawer.accent);
                self.compact_power
                    .render_grid(list, theme, Self::power_grid(h), self.power_hover);
                if let Some(value) = self
                    .power_details()
                    .and_then(|power| power.focus_label(self.focus.power))
                {
                    render_focus_text(list, theme, focus, &value);
                }
            }
            Section::Workspace => {
                crate::workspace_defaults::draw_icon(list, icon, theme.colors.drawer.accent);
                if let Some((_, value)) = self.workspace_heading.as_ref() {
                    render_focus_text(list, theme, focus, value);
                }
            }
            Section::Screensaver => {
                draw_saver_icon(list, icon, theme.colors.drawer.accent);
                if let Some(value) = self.saver_readout.as_deref() {
                    render_focus_text(list, theme, focus, value);
                }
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
        let Some(child) = self.children[section.index()].as_mut() else {
            return PopupEventResult::Ignored;
        };
        let child = child.popup_mut();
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
    fn view_key(&self) -> Option<&str> {
        Some(self.initial_section.map_or(ID, Section::pin_id))
    }

    fn desired_size(&self, _: &ThemeContext) -> Size {
        Size::new(412., 680.)
    }

    fn presentation_scale(&self) -> f32 {
        1.
    }

    fn render(&self, canvas: &mut Pixmap, theme: &ThemeContext, bounds: Rect) {
        let scale = hyprdeck_core::popup::raster_scale();
        if self.paint_saver_frame_only(canvas, theme, bounds, scale) {
            return;
        }
        canvas.fill(tiny_skia::Color::TRANSPARENT);
        draw::fill_rect(
            canvas,
            bounds,
            crate::render_utils::dim_color(theme.colors.drawer.background, 235. / 255.),
        );
        let font = &theme.fonts.family;
        draw::draw_text(
            canvas,
            "Quick Controls",
            Rect::new(16., 8., 226., 36.),
            font,
            22.,
            theme.colors.drawer.foreground,
        );
        let (edit, gear) = Self::header_buttons(bounds);
        Self::paint_header_icon(
            theme,
            canvas,
            edit,
            HeaderIcon::Padlock { open: self.editing },
            self.editing,
            self.header_hover == Some(HeaderButton::Edit),
        );
        Self::paint_header_icon(
            theme,
            canvas,
            gear,
            HeaderIcon::Settings,
            false,
            self.header_hover == Some(HeaderButton::Gear),
        );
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
            draw::paint_detail_card(
                &mut list,
                Rect::new(h.x, h.y, h.width, bottom - h.y),
                theme,
                if target {
                    draw::DetailCardState::DragTarget
                } else if self.hover == Some(row.section) && !moving {
                    draw::DetailCardState::Hovered
                } else {
                    draw::DetailCardState::Resting
                },
            );
            if self.editing {
                draw::draw_text(
                    &mut list,
                    row.section.label(),
                    Rect::new(h.x + 14., h.y, (h.width - 56.).max(0.), ROW),
                    font,
                    17.,
                    theme.colors.drawer.accent,
                );
            } else {
                self.render_compact_row(&mut list, theme, row);
                self.paint_pin(&mut list, theme, row.section, h);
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
                theme.colors.drawer.accent,
            );
            if let Some(body) = row.body
                && body.y + body.height > 0.
                && body.y < viewport
                && let Some(mut child) = Pixmap::new(
                    (body.width * scale).ceil() as u32,
                    (body.height * scale).ceil() as u32,
                )
            {
                self.children[row.section.index()]
                    .as_ref()
                    .expect("laid-out child")
                    .popup()
                    .render(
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
                theme.colors.drawer.muted,
            );
        }
        blit(canvas, &list, 0, start as i32);
        self.cache_saver_raster(canvas, theme, bounds, scale, &rows);
        *self.layout.borrow_mut() = rows;
    }

    fn handle_event(&mut self, event: &InputEvent, bounds: Rect) -> PopupEventResult {
        self.invalidate_saver_raster();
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
                    self.power_hover = None;
                    self.scroll.set(0.);
                    if self.editing {
                        self.close_saver();
                    }
                    return PopupEventResult::Handled;
                }
                if let Some(section) = self.pin_at(x, y) {
                    let pinned = !self.pins[section.index()];
                    if crate::widget_tray::set_pinned(section.pin_id(), pinned).is_ok() {
                        self.pins[section.index()] = pinned;
                    }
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
                        if !title_clicked
                            && !matches!(
                                section,
                                Section::Power | Section::Screensaver | Section::Workspace
                            )
                        {
                            return PopupEventResult::Ignored;
                        }
                        self.expanded[section.index()] = !self.expanded[section.index()];
                        if section == Section::Screensaver && !self.expanded[section.index()] {
                            self.close_saver();
                        }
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
            InputEvent::MouseMove { x, y } => {
                let (edit, gear) = Self::header_buttons(bounds);
                let point = Point::new(x, y);
                let header = if edit.contains(point) {
                    Some(HeaderButton::Edit)
                } else if gear.contains(point) {
                    Some(HeaderButton::Gear)
                } else {
                    None
                };
                let next = self.card_at(bounds, x, y);
                let power = self.power_hover_at(x, y);
                let pin = self.pin_at(x, y);
                let changed = (std::mem::replace(&mut self.pin_hover, pin) != pin)
                    | (std::mem::replace(&mut self.hover, next) != next)
                    | (std::mem::replace(&mut self.header_hover, header) != header)
                    | (std::mem::replace(&mut self.power_hover, power) != power);
                let compact = self.compact_action(event, x, y);
                let result = if matches!(compact, PopupEventResult::Ignored) {
                    self.forward(event, x, y)
                } else {
                    compact
                };
                if changed && matches!(result, PopupEventResult::Ignored) {
                    PopupEventResult::Handled
                } else {
                    result
                }
            }
            InputEvent::MouseRelease { x, y, .. } | InputEvent::MousePress { x, y, .. } => {
                let compact = self.compact_action(event, x, y);
                if matches!(compact, PopupEventResult::Ignored) {
                    self.forward(event, x, y)
                } else {
                    compact
                }
            }
            InputEvent::Scroll { dy, .. } if dy.is_finite() && !self.editing => {
                self.hover = None;
                self.power_hover = None;
                self.scroll
                    .set((self.scroll.get() + dy.signum() * 48.).clamp(0., *self.limit.borrow()));
                PopupEventResult::Handled
            }
            _ => PopupEventResult::Ignored,
        }
    }

    fn pointer_left(&mut self) -> bool {
        self.invalidate_saver_raster();
        self.hover.take().is_some()
            | self.pin_hover.take().is_some()
            | self.header_hover.take().is_some()
            | self.power_hover.take().is_some()
            | self
                .children
                .iter_mut()
                .flatten()
                .fold(false, |dirty, child| {
                    child.popup_mut().pointer_left() | dirty
                })
    }

    fn update(&mut self) -> bool {
        let mut dirty = self.compact_sound.update() && !self.editing;
        if let Ok(mut latest) = self.live_network.try_lock()
            && let Some((summary, content)) = latest.take()
        {
            self.children[Section::Network.index()] = Some(DetailChild::Other(content));
            self.network_summary = summary;
            dirty |= !self.editing;
        }
        if !self.editing {
            for section in Section::ALL {
                let expanded = self.expanded[section.index()];
                match self.children[section.index()].as_mut() {
                    Some(DetailChild::Power(power)) => {
                        dirty |= power.update_for_drawer(expanded, self.focus.power)
                    }
                    Some(DetailChild::Other(child)) if expanded => {
                        dirty |= child.update();
                        if section == Section::Workspace {
                            let heading = crate::workspace_defaults::heading();
                            if self.workspace_heading.as_ref() != Some(&heading) {
                                self.workspace_heading = Some(heading);
                                dirty = true;
                            }
                        }
                    }
                    Some(DetailChild::Saver(saver)) if expanded => dirty |= saver.update(),
                    _ => {}
                }
            }
        }
        if dirty {
            self.invalidate_saver_raster();
        }
        dirty
    }

    fn is_animating(&self) -> bool {
        !self.editing
            && self.expanded[Section::Screensaver.index()]
            && matches!(&self.children[Section::Screensaver.index()], Some(DetailChild::Saver(saver)) if saver.animating())
    }

    fn tick_animation(&mut self, _dt: f32) -> bool {
        if self.is_animating()
            && let Some(DetailChild::Saver(saver)) =
                &mut self.children[Section::Screensaver.index()]
        {
            let was_live = matches!(saver.stream.state(), StreamState::Live(_));
            let dirty = saver.update();
            let is_live = matches!(saver.stream.state(), StreamState::Live(_));
            if dirty {
                if was_live && is_live {
                    self.saver_frame_only.set(true);
                } else {
                    self.invalidate_saver_raster();
                }
            }
            return dirty;
        }
        false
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
                drawer: Default::default(),
                background: crate::render_utils::dim_color(
                    hyprdeck_core::panel::DrawerColors::default().background,
                    235. / 255.,
                ),
                foreground: hyprdeck_core::panel::DrawerColors::default().foreground,
                accent: hyprdeck_core::panel::DrawerColors::default().accent,
                urgent: [204, 0, 0, 255],
                separator: hyprdeck_core::panel::DrawerColors::default().muted,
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

    #[test]
    fn midnight_controls_separate_activation_selection_focus_and_disabled_hover() {
        let theme = theme();
        let p = theme.colors.drawer;
        let bounds = Rect::new(2., 2., 60., 24.);
        for scale in [1, 2] {
            let sample = |role, hovered, focused| {
                let mut pm = Pixmap::new(64 * scale, 28 * scale).unwrap();
                let ink = hyprdeck_core::popup::with_scale(scale as f32, || {
                    draw::paint_control(&mut pm, bounds, &theme, role, hovered, focused)
                });
                (pm, ink)
            };
            let px = |f: &Pixmap, x, y| {
                let c = f.pixel(x * scale, y * scale).unwrap();
                [c.red(), c.green(), c.blue(), c.alpha()]
            };
            use draw::ControlRole::{Disabled, Primary, Secondary, Selected};
            let (regular, ink) = sample(Secondary, false, false);
            assert_eq!(ink, p.foreground);
            assert_eq!(px(&regular, 30, 12), p.surface);
            let (primary, ink) = sample(Primary, false, false);
            assert_eq!(ink, p.control_primary_ink);
            assert_eq!(px(&primary, 30, 12), p.accent);
            let (selected, ink) = sample(Selected, false, false);
            assert_eq!(ink, p.foreground);
            assert_eq!(px(&selected, 30, 12), p.selection);
            assert_eq!(px(&selected, 30, 23), p.accent);
            let (focus, _) = sample(Selected, false, true);
            assert_eq!(px(&focus, 30, 2), p.accent);
            assert_eq!(px(&focus, 30, 3), p.background);
            assert_eq!(px(&focus, 30, 20), p.accent);
            let (hover, _) = sample(Secondary, true, false);
            assert!(px(&hover, 30, 12)[2] < p.surface[2]);
            let (disabled, ink) = sample(Disabled, false, false);
            assert_eq!(ink, p.muted);
            let (attempted, _) = sample(Disabled, true, true);
            assert_eq!(disabled.data(), attempted.data());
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
    fn every_card_focus_is_owner_configurable_without_affecting_other_defaults() {
        let defaults = QuickControlsConfig::default();
        assert_eq!(defaults.focus.power, PowerFocus::Profile);
        assert_eq!(defaults.focus.sound, SoundFocus::Volume);
        assert!(matches!(defaults.focus.network, NetworkFocus::Throughput));
        assert_eq!(defaults.focus.screensaver, SaverFocus::Status);
        let mixed: QuickControlsConfig = toml::from_str(
            "[focus]\npower = 'none'\nsound = 'microphone'\nnetwork = 'ip'\nscreensaver = 'palette'",
        ).unwrap();
        assert_eq!(mixed.focus.power, PowerFocus::None);
        assert_eq!(mixed.focus.sound, SoundFocus::Microphone);
        assert!(matches!(mixed.focus.network, NetworkFocus::Ip));
        assert_eq!(mixed.focus.screensaver, SaverFocus::Palette);
        let partial: QuickControlsConfig = toml::from_str("[focus]\npower = 'gpu_watts'").unwrap();
        assert_eq!(partial.focus.power, PowerFocus::GpuWatts);
        assert_eq!(partial.focus.sound, SoundFocus::Volume);
        assert!(matches!(partial.focus.network, NetworkFocus::Throughput));
        assert_eq!(partial.focus.screensaver, SaverFocus::Status);
        let module = QuickControls::new(partial);
        let schema = module.config_schema();
        assert!(["power", "sound", "network", "screensaver"].into_iter().all(|key| {
            schema.fields.iter().any(|field| field.key == format!("focus.{key}")
                && matches!(&field.field_type, ConfigFieldType::LabeledChoice { options, .. } if options.iter().any(|option| option == "none")))
        }));
    }

    #[test]
    fn focus_slots_keep_fixed_title_and_disclosure_edges_with_narrow_fallback() {
        let left = 12.;
        let header = Rect::new(left, 66., 388., 58.);
        let (short_title, short_focus) = heading_areas(header, 45.);
        let (long_title, long_focus) = heading_areas(header, 110.);
        assert_eq!(short_title.x, left + 50.);
        assert_eq!(short_title.x, long_title.x);
        assert_eq!(short_focus.y, short_title.y);
        assert_eq!(
            short_focus.x + short_focus.width,
            long_focus.x + long_focus.width
        );
        assert_eq!(
            long_focus.x + long_focus.width,
            header.x + header.width - 75.
        );
        assert!(long_focus.x >= long_title.x + long_title.width + 12.);
        let (_, narrow_context) = heading_areas(Rect::new(left, 66., 120., 58.), 100.);
        assert_eq!(narrow_context.width, 0.);
    }

    #[test]
    fn compact_card_icons_and_pins_share_title_center_without_overlap() {
        let theme = theme();
        let width = 388.;
        let y = 19.;
        for section in Section::ALL {
            let header = Rect::new(12., y, width, section.compact_height());
            let (title, focus) = heading_areas(header, 110.);
            let pin = ControlsDrawer::pin_rect(header);
            let icon = ControlsDrawer::compact_icon(header);
            assert_eq!(icon.center().y, title.center().y);
            assert_eq!(pin.center().y, title.center().y);
            assert!(focus.x + focus.width < pin.x);
            assert!(icon.x + icon.width < title.x);
        }
        let mut frame = Pixmap::new(350, 220).unwrap();
        let bounds = Rect::new(0., 0., 350., 170.);
        let [before, current, after] = SaverPreview::row(bounds, SaverChoice::Shader);
        assert!(before.x + before.width < current.x && current.x + current.width < after.x);
        assert_eq!(before.center().y, current.center().y);
        assert_eq!(after.center().y, current.center().y);
        let saver = SaverPreview {
            command: "/nonexistent".into(),
            helper: "/nonexistent".into(),
            stream: SaverStream::new("/nonexistent".into()),
            hover: None,
            catalog: None,
            catalog_request: None,
            requested: false,
            menu: None,
        };
        saver.paint_arrow(&mut frame, &theme, before, false, true);
        saver.paint_arrow(&mut frame, &theme, after, true, true);
        // No dependency on a glyph being present or its bearing in a system font.
        assert_ne!(
            frame
                .pixel(before.center().x as u32, before.center().y as u32)
                .unwrap()
                .alpha(),
            0
        );
        assert_ne!(
            frame
                .pixel(after.center().x as u32, after.center().y as u32)
                .unwrap()
                .alpha(),
            0
        );
    }

    #[test]
    fn network_compact_renders_only_the_single_header_line() {
        let module = QuickControls::new(QuickControlsConfig::default());
        let drawer = ControlsDrawer::new(
            (
                module.sound.popup_content().unwrap(),
                module.network.popup_content().unwrap(),
                module.power.popup(),
            ),
            Arc::default(),
            module.sound.popup(),
            module.network.compact_snapshot(),
            module.power.popup(),
            None,
        );
        let height = Section::Network.compact_height();
        assert_eq!(height, Section::Workspace.compact_height());
        let row = CardLayout {
            section: Section::Network,
            header: Rect::new(0., 0., 388., height),
            body: None,
        };
        let mut frame = Pixmap::new(388, height as u32).unwrap();
        drawer.render_compact_row(&mut frame, &theme(), &row);
        assert!((0..30).any(|y| (0..388).any(|x| frame.pixel(x, y).unwrap().alpha() > 0)));
        assert!(
            (32..height as u32).all(|y| (0..388).all(|x| frame.pixel(x, y).unwrap().alpha() == 0))
        );
    }

    #[test]
    fn drag_is_locked_until_unlock_and_reopens_with_saved_order() {
        let module = QuickControls::new(QuickControlsConfig::default());
        let dir = std::env::temp_dir().join(format!("hyprdeck-quick-edit-{}", std::process::id()));
        let file = dir.join("quick-controls.json");
        let open = || {
            ControlsDrawer::new(
                (
                    module.sound.popup_content().unwrap(),
                    module.network.popup_content().unwrap(),
                    module.power.popup(),
                ),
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
            [
                Section::Network,
                Section::Power,
                Section::Sound,
                Section::Workspace,
                Section::Screensaver
            ]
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
    fn header_buttons_paint_independent_hover_and_clear_on_leave() {
        let module = QuickControls::new(QuickControlsConfig::default());
        let mut drawer = module.popup_content().unwrap();
        let bounds = Rect::new(0., 0., 412., 600.);
        let (edit, gear) = ControlsDrawer::header_buttons(bounds);
        let theme = theme();
        let render = |drawer: &dyn PopupContent| {
            let mut frame = Pixmap::new(412, 600).unwrap();
            drawer.render(&mut frame, &theme, bounds);
            frame
        };
        let move_to = |rect: Rect| InputEvent::MouseMove {
            x: rect.center().x,
            y: rect.center().y,
        };
        let edge = |frame: &Pixmap, rect: Rect| {
            frame.pixel(rect.x as u32 + rect.width as u32 / 2, rect.y as u32)
        };
        let idle = render(&*drawer);
        assert!(matches!(
            drawer.handle_event(&move_to(edit), bounds),
            PopupEventResult::Handled
        ));
        let on_edit = render(&*drawer);
        assert_ne!(edge(&idle, edit), edge(&on_edit, edit));
        assert_eq!(edge(&idle, gear), edge(&on_edit, gear));
        assert!(matches!(
            drawer.handle_event(&move_to(gear), bounds),
            PopupEventResult::Handled
        ));
        let on_gear = render(&*drawer);
        assert_eq!(edge(&idle, edit), edge(&on_gear, edit));
        assert_ne!(edge(&idle, gear), edge(&on_gear, gear));
        assert!(drawer.pointer_left());
        assert_eq!(idle.data(), render(&*drawer).data());
        assert!(!drawer.pointer_left());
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
            (
                module.sound.popup_content().unwrap(),
                module.network.popup_content().unwrap(),
                module.power.popup(),
            ),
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
        drawer.expanded = [false, true, true, false, false];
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
    fn optional_screensaver_starts_compact_and_previews_without_locking() {
        let module = QuickControls::new(QuickControlsConfig::default());
        let make = || {
            ControlsDrawer::new(
                (
                    module.sound.popup_content().unwrap(),
                    module.network.popup_content().unwrap(),
                    module.power.popup().with_profiles(None),
                ),
                Arc::default(),
                module.sound.popup(),
                module.network.compact_snapshot(),
                module.power.popup(),
                None,
            )
        };
        let mut drawer = make().with_saver(Some(Path::new("/fixture/hyprsaver")));
        let mut frame = Pixmap::new(412, 600).unwrap();
        let bounds = Rect::new(0., 0., 412., 600.);
        let theme = theme();
        assert_eq!(make().layout(&theme, bounds).len(), 3);
        drawer.render(&mut frame, &theme, bounds);
        let initial = drawer.layout.borrow();
        assert_eq!(initial[0].section, Section::Power);
        let saver = initial[3];
        assert_eq!(saver.section, Section::Screensaver);
        assert!(saver.body.is_none());
        drop(initial);
        let power = drawer.layout.borrow()[0].header;
        // The visible card outside its action squares also opens details.
        assert!(matches!(
            drawer.handle_event(&press(power.x + 4., HEADER + power.y + 100.), bounds),
            PopupEventResult::Handled
        ));
        assert!(drawer.expanded[Section::Power.index()]);
        assert!(matches!(
            drawer.handle_event(&press(power.x + 4., HEADER + power.y + 100.), bounds),
            PopupEventResult::Handled
        ));
        assert!(!drawer.expanded[Section::Power.index()]);
        assert!(matches!(
            drawer.handle_event(
                &press(saver.header.center().x, HEADER + saver.header.center().y),
                bounds
            ),
            PopupEventResult::Handled
        ));
        drawer.render(&mut frame, &theme, bounds);
        let body = drawer.layout.borrow()[3].body.unwrap();
        let button = SaverPreview::button(
            Rect::new(body.x, HEADER + body.y, body.width, body.height),
            true,
        );
        assert!(
            matches!(drawer.handle_event(&press(button.center().x, button.center().y), bounds),
            PopupEventResult::Action(Action::Exec { command, args }) if command == "/fixture/hyprsaver" && args == ["--preview"])
        );
    }

    #[test]
    fn live_saver_compositing_matches_full_redraw_and_invalidates() {
        let module = QuickControls::new(QuickControlsConfig::default());
        let make = || {
            ControlsDrawer::new(
                (
                    module.sound.popup_content().unwrap(),
                    module.network.popup_content().unwrap(),
                    module.power.popup().with_profiles(None),
                ),
                Arc::default(),
                module.sound.popup(),
                module.network.compact_snapshot(),
                module.power.popup(),
                None,
            )
            .with_saver(Some(Path::new("/fixture/hyprsaver")))
        };
        let mut theme = theme();
        let bounds = Rect::new(0., 0., 412., 600.);
        for scale in [1., 2.] {
            let mut drawer = make();
            drawer.expanded[Section::Screensaver.index()] = true;
            let frame = |red: u8| {
                image::RgbaImage::from_fn(128, 128, |x, y| {
                    image::Rgba([red, x as u8, y as u8, 255])
                })
            };
            let assign = |drawer: &mut ControlsDrawer, red| {
                let Some(DetailChild::Saver(saver)) =
                    &mut drawer.children[Section::Screensaver.index()]
                else {
                    panic!("fixture saver")
                };
                saver.stream.set_test_frame(frame(red));
            };
            let mut first = Pixmap::new((412. * scale) as u32, (600. * scale) as u32).unwrap();
            let mut fast = first.clone();
            let mut full = first.clone();
            assign(&mut drawer, 16);
            hyprdeck_core::popup::with_scale(scale, || drawer.render(&mut first, &theme, bounds));
            assert!(drawer.saver_raster.borrow().is_some());
            assign(&mut drawer, 240);
            drawer.saver_frame_only.set(true);
            assert!(hyprdeck_core::popup::with_scale(scale, || drawer
                .paint_saver_frame_only(&mut fast, &theme, bounds, scale)));
            assert_ne!(first.data(), fast.data());
            hyprdeck_core::popup::with_scale(scale, || drawer.render(&mut full, &theme, bounds));
            let (local, (ox, oy)) = {
                let raster = drawer.saver_raster.borrow();
                let raster = raster.as_ref().unwrap();
                (raster.thumbnail, raster.thumbnail_origin)
            };
            let inside = Rect::new(
                ox as f32 + local.x * scale,
                oy as f32 + local.y * scale,
                local.width * scale,
                local.height * scale,
            );
            for (i, (a, b)) in fast
                .data()
                .as_chunks::<4>()
                .0
                .iter()
                .zip(full.data().as_chunks::<4>().0.iter())
                .enumerate()
            {
                if a != b {
                    let x = (i % fast.width() as usize) as f32;
                    let y = (i / fast.width() as usize) as f32;
                    // Interpolation over a transparent temporary image can round
                    // differently from interpolation onto the opaque child background.
                    assert!(
                        inside.contains(Point::new(x, y))
                            && a.iter().zip(b).all(|(a, b)| a.abs_diff(*b) <= 1),
                        "changed pixel outside rounding tolerance at {x}, {y}, scale {scale}: {a:?} vs {b:?}"
                    );
                }
            }
            let color = theme.colors.drawer.accent;
            theme.colors.drawer.accent = [255, 34, 87, 255];
            drawer.saver_frame_only.set(true);
            assert!(
                !drawer.paint_saver_frame_only(&mut fast, &theme, bounds, scale),
                "changed palettes must not use a cached raster"
            );
            theme.colors.drawer.accent = color;
            drawer.pointer_left();
            assert!(drawer.saver_raster.borrow().is_none());
        }
    }

    #[test]
    fn saver_controls_select_catalog_entries_and_dispatch_exact_pair() {
        let mut saver = SaverPreview {
            command: "/fixture/installed/hyprsaver".into(),
            helper: "/fixture/libexec/hyprsaver-preview".into(),
            stream: SaverStream::new("/fixture/libexec/hyprsaver-preview".into()),
            catalog: Some(SaverCatalog {
                shaders: (0..6).map(|i| format!("shader-{i}")).collect(),
                palettes: vec!["blue".into(), "realistic".into()],
                shader: "shader-0".into(),
                palette: "blue".into(),
            }),
            catalog_request: None,
            requested: true,
            hover: None,
            menu: None,
        };
        let bounds = Rect::new(0., 0., 368., 174.);
        let click = |saver: &mut SaverPreview, target: Rect| {
            saver.handle_event(&press(target.center().x, target.center().y), bounds)
        };
        assert!(matches!(
            click(
                &mut saver,
                SaverPreview::row(bounds, SaverChoice::Shader)[0]
            ),
            PopupEventResult::Handled
        ));
        assert_eq!(saver.items(SaverChoice::Shader).unwrap().1, "shader-5");
        click(
            &mut saver,
            SaverPreview::row(bounds, SaverChoice::Shader)[1],
        );
        let page = SaverPreview::menu_item(bounds, 4);
        click(
            &mut saver,
            Rect::new(page.x, page.y, page.width / 2., page.height),
        );
        click(&mut saver, SaverPreview::menu_item(bounds, 2));
        click(
            &mut saver,
            SaverPreview::row(bounds, SaverChoice::Palette)[2],
        );
        assert!(
            matches!(click(&mut saver, SaverPreview::button(bounds, false)),
            PopupEventResult::Action(Action::Exec { command, args })
            if command == "/fixture/libexec/hyprsaver-preview" && args == ["preview-fullscreen", "--shader", "shader-2", "--palette", "realistic"])
        );
        assert!(
            matches!(click(&mut saver, SaverPreview::button(bounds, true)),
            PopupEventResult::Action(Action::Exec { command, args })
            if command == "/fixture/installed/hyprsaver" && args == ["--preview", "--shader", "shader-2", "--palette", "realistic"])
        );
        saver.close();
        assert_eq!(saver.items(SaverChoice::Shader).unwrap().1, "shader-2");
    }

    #[test]
    fn order_round_trips_and_duplicates_fall_back() {
        let dir = std::env::temp_dir().join(format!("hyprdeck-quick-order-{}", std::process::id()));
        let file = dir.join("quick-controls.json");
        let reversed = [
            Section::Power,
            Section::Network,
            Section::Sound,
            Section::Workspace,
            Section::Screensaver,
        ];
        assert_eq!(load_order(Some(&file)), Section::DEFAULT_ORDER);
        save_order(&file, &reversed).unwrap();
        assert_eq!(load_order(Some(&file)), reversed);
        fs::write(&file, br#"["power","network","sound"]"#).unwrap();
        assert_eq!(load_order(Some(&file)), reversed);
        fs::write(&file, br#"["network","network","power"]"#).unwrap();
        assert_eq!(load_order(Some(&file)), Section::DEFAULT_ORDER);
        fs::remove_dir_all(dir).unwrap();
    }
}

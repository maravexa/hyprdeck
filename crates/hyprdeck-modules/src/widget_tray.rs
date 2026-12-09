//! Pinned Quick Controls widgets, sharing the real drawer's content and focus.
use std::{
    cell::RefCell,
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    sync::{Mutex, MutexGuard, OnceLock},
    time::{SystemTime, UNIX_EPOCH},
};

use hyprdeck_core::{
    EventResult, InputEvent, ModuleConfigSchema, PanelModule, Pixmap, Point, PopupContent, Rect,
    Size, ThemeContext, UpdateContext,
};

use crate::{quick_controls, render_utils as draw};

pub const ID: &str = "widget_tray";
const DEFAULT_PINS: &[&str] = &["sound"];
const PIN_IDS: &[&str] = &["power", "sound", "network", "workspace", "screensaver"];
const MAX_STATE_BYTES: u64 = 4096;

fn valid_id(value: &str) -> Option<&'static str> {
    PIN_IDS.iter().copied().find(|id| *id == value)
}

fn pin_path() -> Option<PathBuf> {
    std::env::var_os("XDG_STATE_HOME")
        .filter(|value| Path::new(value).is_absolute())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/state")))
        .map(|home| home.join("hyprdeck/quick-controls-pins.json"))
}

fn load(path: Option<&Path>) -> Vec<&'static str> {
    let saved = path.and_then(|path| {
        let file = File::open(path).ok()?;
        if file.metadata().ok()?.len() >= MAX_STATE_BYTES {
            return None;
        }
        let mut raw = Vec::new();
        file.take(MAX_STATE_BYTES).read_to_end(&mut raw).ok()?;
        serde_json::from_slice::<Vec<String>>(&raw).ok()
    });
    let Some(saved) = saved else {
        return DEFAULT_PINS.to_vec();
    };
    let mut pins = Vec::with_capacity(PIN_IDS.len());
    for id in saved {
        if let Some(id) = valid_id(&id)
            && !pins.contains(&id)
        {
            pins.push(id);
        }
    }
    pins
}

fn save(path: &Path, pins: &[&str]) -> io::Result<()> {
    let dir = path
        .parent()
        .ok_or_else(|| io::Error::other("missing widget state directory"))?;
    fs::create_dir_all(dir)?;
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let tmp = dir.join(format!(
        ".quick-controls-pins-{}-{nonce}.tmp",
        std::process::id()
    ));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp)?;
    let write = (|| {
        serde_json::to_writer(&mut file, pins)?;
        file.write_all(b"\n")?;
        file.sync_all()?;
        fs::rename(&tmp, path)
    })();
    if write.is_err() {
        let _ = fs::remove_file(tmp);
    }
    write
}

struct PinState {
    path: Option<PathBuf>,
    pins: Vec<&'static str>,
}

fn pin_state() -> MutexGuard<'static, PinState> {
    static STATE: OnceLock<Mutex<PinState>> = OnceLock::new();
    STATE
        .get_or_init(|| {
            let path = pin_path();
            let pins = load(path.as_deref());
            Mutex::new(PinState { path, pins })
        })
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

pub(crate) fn is_pinned(id: &str) -> bool {
    pin_state().pins.contains(&id)
}

pub(crate) fn set_pinned(id: &str, enabled: bool) -> io::Result<()> {
    let id = valid_id(id)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "unknown quick control"))?;
    let mut state = pin_state();
    let mut pins = state.pins.clone();
    if enabled {
        if !pins.contains(&id) {
            pins.push(id);
        }
    } else {
        pins.retain(|pin| *pin != id);
    }
    if pins != state.pins {
        let path = state
            .path
            .as_deref()
            .ok_or_else(|| io::Error::other("cannot find XDG state home"))?;
        save(path, &pins)?;
        state.pins = pins;
    }
    Ok(())
}

thread_local! {
    /// A request local to one synchronous popup creation, never shared across monitors.
    static FOCUS: RefCell<Option<&'static str>> = const { RefCell::new(None) };
}

pub(crate) fn take_focus() -> Option<String> {
    FOCUS.with(|slot| slot.take().map(str::to_owned))
}

fn with_focus<T>(id: &'static str, build: impl FnOnce() -> T) -> T {
    let previous = FOCUS.replace(Some(id));
    let result = build();
    FOCUS.replace(previous);
    result
}

pub(crate) struct WidgetTray {
    pins: Vec<&'static str>,
    hovered: Option<usize>,
}

impl Default for WidgetTray {
    fn default() -> Self {
        Self {
            pins: pin_state().pins.clone(),
            hovered: None,
        }
    }
}

impl WidgetTray {
    fn cells(bounds: Rect) -> impl Iterator<Item = Rect> {
        let side = bounds.height;
        let start = bounds.x;
        let limit = bounds.x + bounds.width - draw::status_divider_width(side);
        (0..PIN_IDS.len())
            .map(move |i| Rect::new(start + side * i as f32, bounds.y, side, side))
            .take_while(move |cell| cell.x + side <= limit + 0.01)
    }

    fn hit(&self, point: Point, bounds: Rect) -> Option<usize> {
        Self::cells(bounds)
            .take(self.pins.len())
            .position(|cell| cell.contains(point))
    }

    fn draw_icon(canvas: &mut Pixmap, glyph: Rect, id: &str, ink: [u8; 4]) {
        match id {
            "power" => draw::draw_power_icon(canvas, glyph, ink),
            "sound" => {
                // The reusable speaker occupies 15 of its 24 design units vertically.
                // Match the painted height (not the canvas) of other top-bar icons.
                let side = glyph.height * (24. / 15.);
                let center = glyph.center();
                let speaker = Rect::new(center.x - side / 2., center.y - side / 2., side, side);
                draw::draw_speaker_icon(canvas, speaker, ink, 55, false);
            }
            "network" => crate::network::draw_ethernet_icon(canvas, glyph, ink),
            "workspace" => crate::workspace_defaults::draw_icon(canvas, glyph, ink),
            "screensaver" => {
                let monitor = glyph.inset(1., 2., 1., 5.);
                draw::stroke_rounded_rect(canvas, monitor, ink, 2., 1.6);
                draw::draw_line(
                    canvas,
                    Point::new(glyph.center().x - 3.5, glyph.y + glyph.height - 1.),
                    Point::new(glyph.center().x + 3.5, glyph.y + glyph.height - 1.),
                    ink,
                    1.6,
                );
            }
            _ => {}
        }
    }
}

impl PanelModule for WidgetTray {
    fn prefers_natural_side_width(&self) -> bool {
        true
    }

    fn id(&self) -> &str {
        ID
    }

    fn desired_size(&self, theme: &ThemeContext) -> Size {
        let side = theme.icon_slot_size;
        let width = if self.pins.is_empty() {
            0.
        } else {
            draw::status_divider_width(side) + side * self.pins.len() as f32
        };
        Size::new(width, side)
    }

    fn update(&mut self, _: &UpdateContext<'_>) -> bool {
        let state = pin_state();
        if self.pins == state.pins {
            false
        } else {
            self.pins.clone_from(&state.pins);
            self.hovered = None;
            true
        }
    }

    fn render(&self, canvas: &mut Pixmap, theme: &ThemeContext, bounds: Rect) {
        if self.pins.is_empty() || bounds.width < bounds.height {
            return;
        }
        let divider_width = draw::status_divider_width(bounds.height);
        let divider = Rect::new(
            bounds.x + bounds.width - divider_width,
            bounds.y,
            divider_width,
            bounds.height,
        );
        draw::paint_status_divider(canvas, theme, divider);
        for (i, (cell, id)) in Self::cells(bounds).zip(&self.pins).enumerate() {
            if self.hovered == Some(i) {
                draw::paint_hover(canvas, cell.inset(1., 1., 1., 1.), theme, 6.);
            }
            Self::draw_icon(
                canvas,
                draw::top_bar_glyph(cell, theme),
                id,
                theme.colors.foreground,
            );
        }
    }

    fn handle_event(&mut self, event: &InputEvent, bounds: Rect) -> EventResult {
        if let InputEvent::MouseMove { x, y } = *event {
            let hovered = self.hit(Point::new(x, y), bounds);
            if std::mem::replace(&mut self.hovered, hovered) != hovered {
                return EventResult::Handled;
            }
        }
        EventResult::Ignored
    }

    fn config_schema(&self) -> ModuleConfigSchema {
        ModuleConfigSchema {
            module_id: ID.to_owned(),
            fields: Vec::new(),
        }
    }

    fn has_popup(&self) -> bool {
        !self.pins.is_empty()
    }

    fn popup_group(&self) -> Option<&str> {
        Some(quick_controls::ID)
    }

    fn popup_accepts_point(&self, point: Point, bounds: Rect) -> bool {
        self.hit(point, bounds).is_some()
    }

    fn popup_can_retarget(&self) -> bool {
        true
    }

    fn grouped_popup_at(
        &self,
        siblings: &[Box<dyn PanelModule>],
        point: Point,
        bounds: Rect,
    ) -> Option<Box<dyn PopupContent>> {
        let id = *self.pins.get(self.hit(point, bounds)?)?;
        let controls = siblings
            .iter()
            .find(|module| module.id() == quick_controls::ID)?;
        with_focus(id, || controls.popup_content())
    }

    fn paints_own_hover(&self) -> bool {
        true
    }

    fn pointer_left(&mut self) -> bool {
        self.hovered.take().is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pin_store_roundtrips_default_explicit_empty_and_unique_valid_ids() {
        let dir = std::env::temp_dir().join(format!(
            "hyprdeck-pins-test-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let path = dir.join("pins.json");
        assert_eq!(load(Some(&path)), ["sound"]);
        save(&path, &[]).unwrap();
        assert!(load(Some(&path)).is_empty());
        fs::write(&path, r#"["sound","network","invalid","sound"]"#).unwrap();
        assert_eq!(load(Some(&path)), ["sound", "network"]);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn divider_is_not_actionable_and_widget_targets_are_distinct() {
        let tray = WidgetTray {
            pins: vec!["sound", "network"],
            hovered: None,
        };
        let bounds = Rect::new(0., 0., 68. + draw::status_divider_width(34.), 34.);
        assert_eq!(tray.hit(Point::new(4., 17.), bounds), Some(0));
        assert_eq!(tray.hit(Point::new(72., 17.), bounds), None);
        assert_eq!(tray.hit(Point::new(20., 17.), bounds), Some(0));
        assert_eq!(tray.hit(Point::new(60., 17.), bounds), Some(1));
        assert!(tray.popup_can_retarget());
    }

    #[test]
    fn speaker_ink_fills_the_shared_glyph_height() {
        let mut canvas = Pixmap::new(34, 34).unwrap();
        let glyph = Rect::new(9., 9., 17., 17.);
        WidgetTray::draw_icon(&mut canvas, glyph, "sound", [255; 4]);
        let rows: Vec<_> = (0..34)
            .filter(|y| (0..34).any(|x| canvas.pixel(x, *y).unwrap().alpha() > 100))
            .collect();
        assert_eq!(rows, (9..26).collect::<Vec<_>>());
    }

    #[test]
    fn focus_is_scoped_and_consumed_by_the_real_controls() {
        assert_eq!(take_focus(), None);
        with_focus("network", || {
            assert_eq!(take_focus().as_deref(), Some("network"));
            assert_eq!(take_focus(), None);
        });
        assert_eq!(take_focus(), None);
    }
}

//! Window list / taskbar module.
//!
//! Renders the active workspace’s windows by app, with an optional window title.
//! Left-click focuses the window; middle-click closes it.
//! Icons are loaded lazily when a new window class is first seen.

use serde::Deserialize;
use unicode_segmentation::UnicodeSegmentation;

use hyprdeck_core::{
    Action, ConfigField, ConfigFieldType, EventResult, InputEvent, ModuleConfigSchema, MouseButton,
    PanelModule, Pixmap, Rect, Size, ThemeContext, UpdateContext, WindowInfo,
};

use crate::{icon_utils, render_utils};

// The widest logical icon is 24 px. Cache enough source detail for a native 4× buffer.
const ICON_SOURCE_PX: u16 = 96;

// ── Config ────────────────────────────────────────────────────────────────────

/// Button rendering style.
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WindowListStyle {
    /// Labeled buttons (classic taskbar).
    #[default]
    Buttons,
    /// Icon-only compact view.
    Icons,
    /// Icon with application and optional window labels.
    IconLabel,
}

/// Configuration for the window list / taskbar module.
#[derive(Debug, Deserialize)]
pub struct WindowListConfig {
    /// Display style.
    #[serde(default)]
    pub style: WindowListStyle,
    /// Limit list to windows on the current workspace.
    #[serde(default = "default_true")]
    pub current_workspace_only: bool,
    /// Maximum button width in logical pixels.
    #[serde(default = "default_max_width")]
    pub max_button_width: f32,
    /// Minimum button width in logical pixels.
    #[serde(default = "default_min_width")]
    pub min_button_width: f32,
    /// Opt in to the current window/tab title as a secondary label.
    #[serde(default)]
    pub show_window_title: bool,
}

impl Default for WindowListConfig {
    fn default() -> Self {
        Self {
            style: WindowListStyle::default(),
            current_workspace_only: default_true(),
            max_button_width: default_max_width(),
            min_button_width: default_min_width(),
            show_window_title: false,
        }
    }
}

fn default_true() -> bool {
    true
}
fn default_max_width() -> f32 {
    200.0
}
fn default_min_width() -> f32 {
    60.0
}

// ── Module ────────────────────────────────────────────────────────────────────

struct WindowButton {
    info: WindowInfo,
    application: String,
    secondary: Option<String>,
    icon: Option<image::RgbaImage>,
}

pub(crate) fn application_label(class: &str) -> String {
    if let Some(label) = icon_utils::window_app_name(class) {
        return label.to_owned();
    }
    let class = class
        .trim()
        .rsplit('.')
        .find(|part| !part.is_empty())
        .unwrap_or("");
    let parts: Vec<_> = class
        .split(['-', '_', ' '])
        .filter(|word| !word.is_empty())
        .map(|word| {
            let mut chars = word.chars();
            chars
                .next()
                .map(|first| first.to_uppercase().to_string() + chars.as_str())
                .unwrap_or_default()
        })
        .collect();
    if parts.is_empty() {
        "Application".to_owned()
    } else {
        parts.join(" ")
    }
}

fn secondary_label(title: &str, application: &str, class: &str) -> Option<String> {
    let title: String = title.split_whitespace().collect::<Vec<_>>().join(" ");
    let same_app = |label: &str| {
        let label = label.trim().to_lowercase();
        label == application.to_lowercase() || label == class.trim().to_lowercase()
    };
    if title.is_empty() || same_app(&title) {
        return None;
    }
    for separator in [" — ", " – ", " - ", " | "] {
        if let Some((content, suffix)) = title.rsplit_once(separator)
            && same_app(suffix)
        {
            let content = content.trim();
            return (!content.is_empty() && !same_app(content)).then(|| content.to_owned());
        }
    }
    Some(title)
}

struct ButtonContent {
    icon: Rect,
    labels: Option<Rect>,
}

fn button_content(button: Rect, icon_only: bool) -> ButtonContent {
    const INSET: f32 = 3.0;
    const MIN_LABEL_WIDTH: f32 = 28.0;
    let icon_slot = button.height.min(button.width).max(0.0);
    let label_width = (button.width - icon_slot - INSET).max(0.0);
    let with_labels = !icon_only && label_width >= MIN_LABEL_WIDTH;
    let slot_width = if with_labels { icon_slot } else { button.width };
    let side = (slot_width.min(button.height) - 2.0 * INSET).clamp(0.0, 24.0);
    ButtonContent {
        icon: Rect::new(
            button.x + (slot_width - side) / 2.0,
            button.y + (button.height - side) / 2.0,
            side,
            side,
        ),
        labels: with_labels
            .then(|| Rect::new(button.x + icon_slot, button.y, label_width, button.height)),
    }
}

fn fit_icon(icon: &image::RgbaImage, slot: Rect) -> Rect {
    let w = icon.width().max(1) as f32;
    let h = icon.height().max(1) as f32;
    let scale = (slot.width / w).min(slot.height / h);
    Rect::new(
        slot.x + (slot.width - w * scale) / 2.0,
        slot.y + (slot.height - h * scale) / 2.0,
        w * scale,
        h * scale,
    )
}

fn elide_label(value: &str, max_graphemes: usize, fits: impl Fn(&str) -> bool) -> Option<String> {
    let boundaries: Vec<_> = value
        .grapheme_indices(true)
        .take(max_graphemes + 1)
        .map(|(index, _)| index)
        .collect();
    if boundaries.len() <= max_graphemes && fits(value) {
        return Some(value.to_owned());
    }
    // Search only whole graphemes, retaining a single suffix even when the
    // compositor title already has a run of dots or an ellipsis.
    let prefix = |end| value[..end].trim_end_matches([' ', '.', '…']);
    let ends = boundaries
        .iter()
        .copied()
        .chain((boundaries.len() <= max_graphemes).then_some(value.len()));
    ends.rev().find_map(|end| {
        let candidate = format!("{}…", prefix(end));
        fits(&candidate).then_some(candidate)
    })
}

fn inline_window_detail(value: &str, room: f32, font: &str, size: f32) -> Option<String> {
    const SEPARATOR: &str = "· ";
    const MAX_TITLE_GRAPHEMES: usize = 15;
    // A separator followed by one letter and ellipsis wastes precious width.
    let useful_prefix = value.graphemes(true).take(4).collect::<String>();
    let needed = if useful_prefix == value {
        format!("{SEPARATOR}{useful_prefix}")
    } else {
        format!("{SEPARATOR}{useful_prefix}…")
    };
    if render_utils::measure_text_line(&needed, font, size) > room {
        return None;
    }
    elide_label(value, MAX_TITLE_GRAPHEMES, |candidate| {
        render_utils::measure_text_line(&format!("{SEPARATOR}{candidate}"), font, size) <= room
    })
    .map(|detail| format!("{SEPARATOR}{detail}"))
}

fn draw_task_labels(
    canvas: &mut Pixmap,
    title: &str,
    secondary: Option<&str>,
    rect: Rect,
    theme: &ThemeContext,
    fg: [u8; 4],
) {
    let primary_font = theme
        .fonts
        .bold_family
        .as_deref()
        .unwrap_or(&theme.fonts.family);
    let size = (rect.height * 0.61).clamp(8.0, 20.0);
    let width = rect.width - 2.0;
    if rect.height < (size * 1.2).ceil() || width <= 0.0 {
        return;
    }
    let text_width = |text: &str| render_utils::measure_text_line(text, primary_font, size);
    let Some(primary) = elide_label(title, 96, |text| text_width(text) <= width) else {
        return;
    };
    render_utils::draw_text(canvas, &primary, rect, primary_font, size, fg);
    if primary != title {
        return; // A narrow button gives all available width to its app name.
    }
    let detail_x = rect.x + text_width(&primary).ceil() + 7.0;
    let room = rect.x + rect.width - detail_x - 2.0;
    let detail_size = (size * 0.78).max(8.0);
    let detail_font = &theme.fonts.family;
    if let Some(detail) =
        secondary.and_then(|value| inline_window_detail(value, room, detail_font, detail_size))
    {
        let color = [fg[0], fg[1], fg[2], (f32::from(fg[3]) * 0.76) as u8];
        let detail_rect = Rect::new(detail_x, rect.y, room + 2.0, rect.height);
        render_utils::draw_text(
            canvas,
            &detail,
            detail_rect,
            detail_font,
            detail_size,
            color,
        );
    }
}

/// Runtime state for the window list module.
pub struct WindowListModule {
    config: WindowListConfig,
    buttons: Vec<WindowButton>,
    /// Index of the currently-hovered button.
    hovered: Option<usize>,
}

impl WindowListModule {
    pub fn new(config: WindowListConfig) -> Self {
        WindowListModule {
            config,
            buttons: Vec::new(),
            hovered: None,
        }
    }

    fn gap() -> f32 {
        2.0
    }

    fn button_width(&self, available_width: f32) -> f32 {
        let n = self.buttons.len().max(1) as f32;
        let total_gaps = (n - 1.0).max(0.0) * Self::gap();
        let per = ((available_width - total_gaps) / n).max(0.0);
        // Minimum width is a preferred size, not permission to overdraw a sibling.
        per.min(self.config.max_button_width.max(1.0))
    }

    fn button_at_x(&self, x: f32, bounds: Rect, btn_w: f32) -> Option<usize> {
        let gap = Self::gap();
        for i in 0..self.buttons.len() {
            let bx = bounds.x + i as f32 * (btn_w + gap);
            if x >= bx && x < bx + btn_w {
                return Some(i);
            }
        }
        None
    }
}

impl PanelModule for WindowListModule {
    fn id(&self) -> &str {
        "window_list"
    }

    fn desired_size(&self, theme: &ThemeContext) -> Size {
        let n = self.buttons.len().max(1) as f32;
        let gap = Self::gap();
        let preferred_width = if matches!(self.config.style, WindowListStyle::Icons) {
            self.config.min_button_width.max(theme.icon_slot_size)
        } else {
            self.config.max_button_width
        };
        let w = n * preferred_width + (n - 1.0).max(0.0) * gap;
        let h = theme.fonts.size + theme.padding.top + theme.padding.bottom;
        // Grow to fill available space — return the preferred width.
        // (height is a hint; horizontal panels stretch modules to bar height)
        Size::new(w, h)
    }

    fn update(&mut self, ctx: &UpdateContext<'_>) -> bool {
        // Use the active workspace for THIS monitor, not the globally focused
        // one. This ensures each bar shows its own monitor's windows even when
        // the user moves focus to a different monitor.
        let active_ws = ctx
            .hypr_state
            .monitors
            .iter()
            .find(|m| m.name == ctx.output_name)
            .map(|m| m.active_workspace)
            .unwrap_or(ctx.hypr_state.active_workspace);

        let new_windows: Vec<WindowInfo> = ctx
            .hypr_state
            .windows
            .iter()
            .filter(|w| {
                if self.config.current_workspace_only {
                    w.workspace_id == active_ws
                } else {
                    true
                }
            })
            .cloned()
            .collect();

        // Compare complete window records. Address-only comparison missed
        // workspace/class changes, which could leave an icon or button stale
        // after a compositor move event.
        if new_windows.len() == self.buttons.len()
            && new_windows
                .iter()
                .zip(self.buttons.iter())
                .all(|(new_window, old_button)| new_window == &old_button.info)
        {
            return false;
        }

        // Rebuild the button list, preserving already-loaded icons.
        let mut new_buttons: Vec<WindowButton> = Vec::with_capacity(new_windows.len());
        for win in new_windows {
            // Re-use app metadata and the icon for title and focus changes.
            let previous = self.buttons.iter().find(|b| b.info.class == win.class);
            let icon = previous.map_or_else(
                || icon_utils::load_window_icon(&win.class, ICON_SOURCE_PX),
                |b| b.icon.clone(),
            );
            let application =
                previous.map_or_else(|| application_label(&win.class), |b| b.application.clone());
            let secondary = self
                .config
                .show_window_title
                .then(|| secondary_label(&win.title, &application, &win.class))
                .flatten();
            new_buttons.push(WindowButton {
                info: win,
                application,
                secondary,
                icon,
            });
        }
        self.buttons = new_buttons;
        true
    }

    fn render(&self, canvas: &mut Pixmap, theme: &ThemeContext, bounds: Rect) {
        if self.buttons.is_empty() {
            return;
        }
        let btn_w = self.button_width(bounds.width);
        let gap = Self::gap();

        for (i, btn) in self.buttons.iter().enumerate() {
            let bx = bounds.x + i as f32 * (btn_w + gap);
            let btn_rect = Rect::new(bx, bounds.y, btn_w, bounds.height);

            let is_focused = btn.info.is_focused;
            let is_hovered = self.hovered == Some(i);

            // Button background — use per-module theme colors.
            let wl_style = &theme.module_styles.window_list;
            let bg = if is_focused {
                wl_style.active_background
            } else {
                wl_style.inactive_background
            };
            render_utils::fill_rounded_rect(canvas, btn_rect, bg, theme.border_radius);
            if is_hovered {
                hyprdeck_core::render::paint_hover(
                    canvas,
                    btn_rect,
                    wl_style.active_background,
                    5.,
                );
            }

            let content = button_content(
                btn_rect,
                matches!(self.config.style, WindowListStyle::Icons),
            );
            if content.icon.width < 1.0 {
                continue;
            }
            if let Some(icon) = &btn.icon {
                render_utils::draw_image(canvas, icon, fit_icon(icon, content.icon), 1.0);
            } else {
                let initial = btn.application.chars().next().unwrap_or('?').to_string();
                render_utils::fill_rounded_rect_alpha(
                    canvas,
                    content.icon,
                    theme.colors.foreground,
                    theme.border_radius.max(2.0),
                    0.14,
                );
                render_utils::draw_text_centered(
                    canvas,
                    &initial,
                    content.icon,
                    &theme.fonts.family,
                    content.icon.height * 0.62,
                    theme.colors.foreground,
                );
            }
            if let Some(labels) = content.labels {
                let fg = if is_focused {
                    wl_style.active_foreground
                } else {
                    wl_style.inactive_foreground
                };
                draw_task_labels(
                    canvas,
                    &btn.application,
                    btn.secondary.as_deref(),
                    labels,
                    theme,
                    fg,
                );
            }
        }
    }

    fn paints_own_hover(&self) -> bool {
        true
    }
    fn pointer_left(&mut self) -> bool {
        self.hovered.take().is_some()
    }

    fn handle_event(&mut self, event: &InputEvent, bounds: Rect) -> EventResult {
        let btn_w = self.button_width(bounds.width);

        match event {
            InputEvent::MouseMove { x, .. } => {
                let new_hover = self.button_at_x(*x, bounds, btn_w);
                if new_hover != self.hovered {
                    self.hovered = new_hover;
                    return EventResult::Handled;
                }
                EventResult::Ignored
            }
            InputEvent::MousePress { x, button, .. } => {
                let Some(idx) = self.button_at_x(*x, bounds, btn_w) else {
                    return EventResult::Ignored;
                };
                let addr = self.buttons[idx].info.address.clone();
                match button {
                    MouseButton::Left => EventResult::Action(Action::HyprDispatch {
                        dispatch: format!("focuswindow address:{addr}"),
                    }),
                    MouseButton::Middle => EventResult::Action(Action::HyprDispatch {
                        dispatch: format!("closewindow address:{addr}"),
                    }),
                    MouseButton::Right => EventResult::Ignored,
                }
            }
            _ => EventResult::Ignored,
        }
    }

    fn config_schema(&self) -> ModuleConfigSchema {
        ModuleConfigSchema {
            module_id: self.id().to_owned(),
            fields: vec![
                ConfigField {
                    key: "style".to_owned(),
                    label: "Display style".to_owned(),
                    description: "How window buttons are rendered.".to_owned(),
                    field_type: ConfigFieldType::Choice {
                        options: vec![
                            "buttons".to_owned(),
                            "icons".to_owned(),
                            "iconlabel".to_owned(),
                        ],
                        default: "buttons".to_owned(),
                    },
                },
                ConfigField {
                    key: "current_workspace_only".to_owned(),
                    label: "Current workspace only".to_owned(),
                    description: "Only show windows from the active workspace.".to_owned(),
                    field_type: ConfigFieldType::Boolean { default: true },
                },
                ConfigField {
                    key: "show_window_title".to_owned(),
                    label: "Show window titles".to_owned(),
                    description: "Show a short window or tab title next to the application name when space permits.".to_owned(),
                    field_type: ConfigFieldType::Boolean { default: false },
                },
                ConfigField {
                    key: "max_button_width".to_owned(),
                    label: "Max button width".to_owned(),
                    description: "Maximum logical pixel width of each window button.".to_owned(),
                    field_type: ConfigFieldType::Float {
                        default: 200.0,
                        min: Some(60.0),
                        max: Some(600.0),
                    },
                },
            ],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hyprdeck_core::HyprState;

    fn win(id: i32, addr: &str, title: &str, class: &str, focused: bool) -> WindowInfo {
        WindowInfo {
            address: addr.to_owned(),
            title: title.to_owned(),
            class: class.to_owned(),
            workspace_id: id,
            is_focused: focused,
            is_fullscreen: false,
            is_urgent: false,
        }
    }

    #[test]
    fn app_only_is_default_and_window_titles_remain_opt_in() {
        let defaults: WindowListConfig = toml::from_str("").unwrap();
        let opt_in: WindowListConfig = toml::from_str("show_window_title = true").unwrap();
        assert!(!defaults.show_window_title);
        assert!(!WindowListConfig::default().show_window_title);
        assert!(opt_in.show_window_title);
        let state = HyprState {
            active_workspace: 1,
            windows: vec![win(1, "0x1", "Example project", "example", true)],
            ..Default::default()
        };
        let ctx = UpdateContext {
            now: chrono::Local::now(),
            hypr_state: &state,
            output_name: "",
        };
        let mut app_only = WindowListModule::new(defaults);
        let mut with_title = WindowListModule::new(opt_in);
        assert!(app_only.update(&ctx) && with_title.update(&ctx));
        assert_eq!(app_only.buttons[0].secondary, None);
        assert_eq!(
            app_only.buttons[0].application,
            with_title.buttons[0].application
        );
        assert_eq!(
            with_title.buttons[0].secondary.as_deref(),
            Some("Example project")
        );
    }

    #[test]
    fn update_detects_new_windows() {
        let mut m = WindowListModule::new(WindowListConfig::default());
        let state = HyprState {
            active_workspace: 1,
            windows: vec![win(1, "0x1", "Firefox", "firefox", true)],
            ..Default::default()
        };
        let ctx = UpdateContext {
            now: chrono::Local::now(),
            hypr_state: &state,
            output_name: "",
        };
        assert!(m.update(&ctx), "first update should return true");
        assert!(!m.update(&ctx), "same state should return false");
    }

    #[test]
    fn active_workspace_filter_works() {
        let mut m = WindowListModule::new(WindowListConfig {
            current_workspace_only: true,
            ..WindowListConfig::default()
        });
        let state = HyprState {
            active_workspace: 1,
            windows: vec![
                win(1, "0x1", "A", "app", false),
                win(2, "0x2", "B", "app2", false),
            ],
            ..Default::default()
        };
        let ctx = UpdateContext {
            now: chrono::Local::now(),
            hypr_state: &state,
            output_name: "",
        };
        m.update(&ctx);
        assert_eq!(m.buttons.len(), 1);
        assert_eq!(m.buttons[0].info.address, "0x1");
    }

    #[test]
    fn button_width_clamped_to_max() {
        let m = WindowListModule::new(WindowListConfig {
            max_button_width: 200.0,
            min_button_width: 60.0,
            ..WindowListConfig::default()
        });
        // 3 windows in 700px → 700/3 ≈ 233, clamped to 200
        assert_eq!(m.button_width(700.0), 200.0);
    }

    #[test]
    fn buttons_fit_the_assigned_width() {
        let mut m = WindowListModule::new(WindowListConfig::default());
        m.buttons = (0..10)
            .map(|_| WindowButton {
                info: win(1, "0x1", "", "", false),
                application: "App".into(),
                secondary: None,
                icon: None,
            })
            .collect();
        let width = m.button_width(400.0);
        let total = width * 10.0 + WindowListModule::gap() * 9.0;
        assert!((total - 400.0).abs() < 0.001);
        assert_eq!(
            m.button_at_x(401.0, Rect::new(0.0, 0.0, 400.0, 32.0), width),
            None
        );
    }

    #[test]
    fn centers_and_letterboxes_icons_in_wide_and_narrow_slots() {
        let button = Rect::new(100.0, 7.0, 200.0, 34.0);
        let labeled = button_content(button, false);
        assert!(labeled.labels.is_some());
        assert_eq!(labeled.icon.center().x, 117.0);
        assert_eq!(labeled.icon.center().y, button.center().y);
        let icon = image::RgbaImage::new(12, 24);
        let fitted = fit_icon(&icon, labeled.icon);
        assert!(fitted.center().distance_to(&labeled.icon.center()) < 0.001);
        assert_eq!(fitted.height, fitted.width * 2.0);
        let narrow = Rect::new(100.0, 7.0, 24.0, 34.0);
        let compact = button_content(narrow, false);
        assert!(compact.icon.center().distance_to(&narrow.center()) < 0.001);
        assert!(compact.labels.is_none());
        assert!(
            button_content(button, true)
                .icon
                .center()
                .distance_to(&button.center())
                < 0.001
        );
    }

    #[test]
    fn secondary_title_elides_duplicate_apps_and_normalizes_line_breaks() {
        assert_eq!(secondary_label("  Firefox  ", "Firefox", "firefox"), None);
        assert_eq!(
            secondary_label("Docs  \n tab — Firefox", "Firefox", "firefox").as_deref(),
            Some("Docs tab")
        );
        assert_eq!(secondary_label(" ", "Firefox", "firefox"), None);
        assert_eq!(
            secondary_label("Quarterly notes", "Firefox", "firefox").as_deref(),
            Some("Quarterly notes")
        );
    }

    #[test]
    fn rendered_icon_pixels_are_centered_in_a_34_pixel_bar() {
        use hyprdeck_core::{ColorPalette, FontConfig, Padding, ResolvedModuleStyles};
        let mut styles = ResolvedModuleStyles::default();
        styles.window_list.inactive_background = [0; 4];
        let theme = ThemeContext {
            colors: ColorPalette {
                drawer: Default::default(),
                background: [0; 4],
                foreground: [255; 4],
                accent: [255; 4],
                urgent: [255; 4],
                separator: [0; 4],
            },
            fonts: FontConfig {
                family: "sans-serif".into(),
                size: 11.0,
                bold_family: None,
                mono_family: None,
            },
            padding: Padding::default(),
            border_radius: 0.0,
            opacity: 1.0,
            icon_slot_size: 34.0,
            icon_padding: 0.0,
            verbose_text_padding: 3.0,
            module_styles: styles,
        };
        let button = Rect::new(72.0, 0.0, 38.0, 34.0);
        let mut images = vec![image::RgbaImage::from_pixel(
            256,
            128,
            image::Rgba([255, 0, 0, 255]),
        )];
        if let Ok(class) = std::env::var("HYPRDECK_TASKBAR_REAL_ICON") {
            images.push({
                let icon = icon_utils::load_window_icon(&class, ICON_SOURCE_PX)
                    .expect("desktop icon for requested app");
                assert!(
                    icon.width().min(icon.height()) >= 48,
                    "insufficient actual source resolution: {:?}",
                    icon.dimensions()
                );
                eprintln!(
                    "installed icon source: {class} {}×{}",
                    icon.width(),
                    icon.height()
                );
                icon
            });
        }
        for (index, icon) in images.into_iter().enumerate() {
            let mut taskbar = WindowListModule::new(WindowListConfig::default());
            taskbar.buttons.push(WindowButton {
                info: win(1, "0x1", "", "app", false),
                application: "App".into(),
                secondary: None,
                icon: Some(icon),
            });
            let mut pm = Pixmap::new(144, 34).unwrap();
            taskbar.render(&mut pm, &theme, button);
            let mut bounds = [pm.width(), pm.height(), 0, 0];
            let mut count = 0;
            for y in 0..pm.height() {
                for x in 0..pm.width() {
                    if pm.pixel(x, y).unwrap().alpha() > 31 {
                        count += 1;
                        bounds = [
                            bounds[0].min(x),
                            bounds[1].min(y),
                            bounds[2].max(x),
                            bounds[3].max(y),
                        ];
                    }
                }
            }
            assert!(count > 96, "rendered icon missing or cropped");
            let center = (
                (bounds[0] + bounds[2] + 1) as f32 / 2.0,
                (bounds[1] + bounds[3] + 1) as f32 / 2.0,
            );
            let top_margin = bounds[1] as f32 - button.y;
            let bottom_margin = button.y + button.height - (bounds[3] + 1) as f32;
            assert!(
                (center.0 - button.center().x).abs() <= 1.0,
                "wrong horizontal center: {bounds:?}"
            );
            assert!(
                top_margin >= 4.0
                    && bottom_margin >= 4.0
                    && (top_margin - bottom_margin).abs() <= 2.0,
                "wrong vertical balance: {bounds:?}"
            );
            if index == 0 {
                assert_eq!(bounds, [79, 11, 102, 22]);
            }
            eprintln!(
                "icon {index}: {bounds:?}, center={center:?}, vertical margins={top_margin}/{bottom_margin}"
            );
            if let Some(path) = std::env::var_os("HYPRDECK_TASKBAR_PIXEL_QA_DIR") {
                pm.save_png(
                    std::path::PathBuf::from(path).join(format!("taskbar-pixel-{index}.png")),
                )
                .unwrap();
            }
        }
    }

    #[test]
    fn live_renderer_centers_a_single_label_line_inside_the_item() {
        use hyprdeck_core::{ColorPalette, FontConfig, Padding, ResolvedModuleStyles};
        let mut styles = ResolvedModuleStyles::default();
        styles.window_list.active_background = [74, 144, 217, 255];
        styles.window_list.active_foreground = [255, 255, 255, 255];
        styles.window_list.inactive_background = [46, 52, 54, 255];
        styles.window_list.inactive_foreground = [238, 238, 236, 255];
        let theme = ThemeContext {
            colors: ColorPalette {
                drawer: Default::default(),
                background: [46, 52, 54, 255],
                foreground: [238, 238, 236, 255],
                accent: [114, 159, 207, 255],
                urgent: [204, 0, 0, 255],
                separator: [85, 87, 83, 255],
            },
            fonts: FontConfig {
                family: "sans-serif".into(),
                size: 11.0,
                bold_family: None,
                mono_family: None,
            },
            padding: Padding::default(),
            border_radius: 0.0,
            opacity: 1.0,
            icon_slot_size: 34.0,
            icon_padding: 0.0,
            verbose_text_padding: 3.0,
            module_styles: styles,
        };
        let mut taskbar = WindowListModule::new(WindowListConfig::default());
        taskbar.buttons = vec![
            WindowButton {
                info: win(1, "0x1", "", "firefox", true),
                application: "Firefox".into(),
                secondary: Some("Project notes and a long tab title".into()),
                icon: icon_utils::load_window_icon("firefox", ICON_SOURCE_PX),
            },
            WindowButton {
                info: win(1, "0x2", "", "org.kde.konsole", false),
                application: "Konsole".into(),
                secondary: None,
                icon: icon_utils::load_window_icon("org.kde.konsole", ICON_SOURCE_PX),
            },
        ];
        let mut pixmap = Pixmap::new(416, 34).unwrap();
        taskbar.render(&mut pixmap, &theme, Rect::new(0.0, 0.0, 402.0, 34.0));
        assert!((402..416).all(|x| (0..34).all(|y| pixmap.pixel(x, y).unwrap().alpha() == 0)));
        let text_rows = |xs: std::ops::Range<u32>| {
            (0..34)
                .filter(|&y| xs.clone().any(|x| pixmap.pixel(x, y).unwrap().red() > 155))
                .collect::<Vec<_>>()
        };
        let primary = text_rows(34..101);
        let secondary = text_rows(105..195);
        let middle =
            |ys: &[u32]| (*ys.first().expect("drawn label") + *ys.last().unwrap()) as f32 / 2.0;
        assert!(
            (middle(&primary) - middle(&secondary)).abs() <= 4.0,
            "labels should share a single row: {primary:?} / {secondary:?}"
        );
        assert!(
            primary
                .iter()
                .chain(&secondary)
                .all(|&y| (3..31).contains(&y)),
            "text touches the panel edge"
        );
        if let Some(path) = std::env::var_os("HYPRDECK_TASKBAR_QA_IMAGE") {
            pixmap.save_png(path).unwrap();
        }
    }

    #[test]
    fn title_elision_limits_graphemes_and_preserves_the_app_at_narrow_widths() {
        let family = "sans-serif";
        let long = "Project notes and a long tab title";
        assert_eq!(
            inline_window_detail(long, 500.0, family, 14.0).as_deref(),
            Some("· Project notes a…")
        );
        assert_eq!(inline_window_detail(long, 16.0, family, 14.0), None);
        let narrow = inline_window_detail(long, 64.0, family, 14.0).unwrap();
        assert!(narrow.starts_with("· Proj"));
        assert!(narrow.ends_with('…'));
        assert!(render_utils::measure_text_line(&narrow, family, 14.0) <= 64.0);
        assert_eq!(
            elide_label("e\u{0301}👍🏽abc", 2, |_| true).as_deref(),
            Some("e\u{0301}👍🏽…")
        );
        assert_eq!(
            elide_label("Word…more", 5, |_| true).as_deref(),
            Some("Word…")
        );
    }

    #[test]
    fn left_click_returns_focus_action() {
        let mut m = WindowListModule::new(WindowListConfig {
            max_button_width: 200.0,
            min_button_width: 60.0,
            ..WindowListConfig::default()
        });
        let state = HyprState {
            active_workspace: 1,
            windows: vec![win(1, "0xABCD", "Firefox", "firefox", true)],
            ..Default::default()
        };
        let ctx = UpdateContext {
            now: chrono::Local::now(),
            hypr_state: &state,
            output_name: "",
        };
        m.update(&ctx);

        let bounds = Rect::new(0.0, 0.0, 600.0, 32.0);
        let result = m.handle_event(
            &InputEvent::MousePress {
                x: 50.0,
                y: 10.0,
                button: MouseButton::Left,
            },
            bounds,
        );
        assert!(
            matches!(result, EventResult::Action(Action::HyprDispatch { dispatch }) if dispatch.contains("0xABCD")),
        );
    }
}

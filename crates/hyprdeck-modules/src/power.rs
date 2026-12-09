//! Power / session module.
//!
//! Displays a power symbol (⏻) on the panel. Clicking opens a popup menu
//! with five session actions: lock, log out, suspend, reboot, and shut down.
//!
//! Commands are configurable via TOML; defaults use `systemctl` and `hyprctl`.

use serde::Deserialize;

use hyprdeck_core::{
    Action, ConfigField, ConfigFieldType, EventResult, InputEvent, ModuleConfigSchema, MouseButton,
    PanelModule, Pixmap, Point, PopupContent, PopupEventResult, Rect, Size, ThemeContext,
    UpdateContext,
};

use crate::render_utils;

#[path = "power_profiles.rs"]
mod profiles;
use profiles::PowerProfiles;
#[path = "power_usage.rs"]
mod usage;
use usage::PowerUsage;

// ── Config ────────────────────────────────────────────────────────────────────

/// Shell commands executed by each power action.
#[derive(Debug, Clone, Deserialize)]
pub struct PowerCommands {
    #[serde(default = "default_shutdown")]
    pub shutdown: String,
    #[serde(default = "default_reboot")]
    pub reboot: String,
    #[serde(default = "default_logout")]
    pub logout: String,
    #[serde(default = "default_lock")]
    pub lock: String,
    #[serde(default = "default_suspend")]
    pub suspend: String,
}

fn default_shutdown() -> String {
    "systemctl poweroff".into()
}
fn default_reboot() -> String {
    "systemctl reboot".into()
}
fn default_logout() -> String {
    "hyprctl dispatch exit".into()
}
fn default_lock() -> String {
    "hyprlock".into()
}
fn default_suspend() -> String {
    "systemctl suspend".into()
}

impl Default for PowerCommands {
    fn default() -> Self {
        Self {
            shutdown: default_shutdown(),
            reboot: default_reboot(),
            logout: default_logout(),
            lock: default_lock(),
            suspend: default_suspend(),
        }
    }
}

/// Configuration for the power module.
#[derive(Debug, Default, Deserialize)]
pub struct PowerConfig {
    #[serde(default)]
    pub commands: PowerCommands,
}

// ── Module ────────────────────────────────────────────────────────────────────

/// Runtime state for the power / session module.
pub struct PowerModule {
    config: PowerConfig,
    /// Whether the cursor is hovering over the icon (for visual feedback).
    hovered: bool,
}

impl PowerModule {
    pub fn new(config: PowerConfig) -> Self {
        Self {
            config,
            hovered: false,
        }
    }
}

impl PanelModule for PowerModule {
    fn id(&self) -> &str {
        "power"
    }

    fn desired_size(&self, theme: &ThemeContext) -> Size {
        let slot = theme.icon_slot_size;
        Size::new(slot, slot)
    }

    fn update(&mut self, _ctx: &UpdateContext<'_>) -> bool {
        false
    }

    fn render(&self, canvas: &mut Pixmap, theme: &ThemeContext, bounds: Rect) {
        if self.hovered {
            let bg = render_utils::dim_color(theme.colors.foreground, 0.12);
            render_utils::fill_rounded_rect(canvas, bounds, bg, theme.border_radius);
        }

        let color = if self.hovered {
            theme.colors.accent
        } else {
            theme.colors.foreground
        };
        render_utils::draw_power_icon(
            canvas,
            render_utils::icon_content_rect(bounds, theme.icon_padding),
            color,
        );
    }

    fn handle_event(&mut self, event: &InputEvent, _bounds: Rect) -> EventResult {
        match event {
            InputEvent::MouseMove { .. } => {
                if !self.hovered {
                    self.hovered = true;
                    EventResult::Handled
                } else {
                    EventResult::Ignored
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
                    key: "commands.shutdown".to_owned(),
                    label: "Shutdown command".to_owned(),
                    description: "Command to power off the system.".to_owned(),
                    field_type: ConfigFieldType::Text {
                        default: default_shutdown(),
                    },
                },
                ConfigField {
                    key: "commands.reboot".to_owned(),
                    label: "Reboot command".to_owned(),
                    description: "Command to restart the system.".to_owned(),
                    field_type: ConfigFieldType::Text {
                        default: default_reboot(),
                    },
                },
                ConfigField {
                    key: "commands.logout".to_owned(),
                    label: "Log out command".to_owned(),
                    description: "Command to end the Hyprland session.".to_owned(),
                    field_type: ConfigFieldType::Text {
                        default: default_logout(),
                    },
                },
                ConfigField {
                    key: "commands.lock".to_owned(),
                    label: "Lock command".to_owned(),
                    description: "Command to lock the screen.".to_owned(),
                    field_type: ConfigFieldType::Text {
                        default: default_lock(),
                    },
                },
                ConfigField {
                    key: "commands.suspend".to_owned(),
                    label: "Suspend command".to_owned(),
                    description: "Command to suspend the system.".to_owned(),
                    field_type: ConfigFieldType::Text {
                        default: default_suspend(),
                    },
                },
            ],
        }
    }

    fn has_popup(&self) -> bool {
        tracing::debug!("{} has_popup called → true", self.id());
        true
    }

    fn popup_content(&self) -> Option<Box<dyn PopupContent>> {
        tracing::debug!("{} popup_content called", self.id());
        Some(Box::new(self.popup()))
    }
}

impl PowerModule {
    pub(crate) fn popup(&self) -> PowerPopup {
        PowerPopup::new(&self.config.commands)
    }
}

// ── Helpers ───────────────────────────────────────────────────────────────────

// ── Power popup ───────────────────────────────────────────────────────────────

struct PowerPopupItem {
    label: &'static str,
    short_label: &'static str,
    icon: PowerIcon,
    command: String,
}

#[derive(Clone, Copy)]
enum PowerIcon {
    Lock,
    LogOut,
    Suspend,
    Reboot,
    ShutDown,
}

impl PowerIcon {
    fn render(self, canvas: &mut Pixmap, bounds: Rect, color: [u8; 4]) {
        use tiny_skia::{LineCap, LineJoin, Paint, PathBuilder, Stroke};
        if bounds.width <= 0. || bounds.height <= 0. {
            return;
        }
        let scale = bounds.width.min(bounds.height) / 24.;
        let center = bounds.center();
        if matches!(self, Self::ShutDown) {
            render_utils::draw_power_icon(canvas, bounds, color);
            return;
        }
        let mut p = PathBuilder::new();
        match self {
            Self::Lock => {
                p.move_to(-6., -1.);
                p.line_to(6., -1.);
                p.quad_to(8., -1., 8., 1.);
                p.line_to(8., 7.);
                p.quad_to(8., 9., 6., 9.);
                p.line_to(-6., 9.);
                p.quad_to(-8., 9., -8., 7.);
                p.line_to(-8., 1.);
                p.quad_to(-8., -1., -6., -1.);
                p.close();
                p.move_to(-4.5, -1.);
                p.line_to(-4.5, -4.5);
                p.cubic_to(-4.5, -10.5, 4.5, -10.5, 4.5, -4.5);
                p.line_to(4.5, -1.);
                p.move_to(0., 3.);
                p.line_to(0., 5.5);
            }
            Self::LogOut => {
                p.move_to(0., -9.);
                p.line_to(-6.5, -9.);
                p.quad_to(-9., -9., -9., -6.5);
                p.line_to(-9., 6.5);
                p.quad_to(-9., 9., -6.5, 9.);
                p.line_to(0., 9.);
                p.move_to(-3., 0.);
                p.line_to(9., 0.);
                p.move_to(5., -4.);
                p.line_to(9., 0.);
                p.line_to(5., 4.);
            }
            Self::Suspend => {
                p.move_to(-1.4, -9.7);
                p.cubic_to(-11.5, -8.6, -12., 5., -4.1, 8.7);
                p.cubic_to(0.9, 11.5, 7.7, 8.1, 9.3, 2.3);
                p.cubic_to(3., 6., -4.9, -0.4, -1.4, -9.7);
                p.close();
            }
            Self::Reboot => {
                p.move_to(6.9, -5.8);
                p.cubic_to(2.5, -11.6, -7.7, -8.9, -9., -2.1);
                p.cubic_to(-10.8, 4.4, -5.2, 10.3, 1.2, 9.);
                p.cubic_to(4.1, 8.6, 7.1, 6.5, 8.2, 3.2);
                p.move_to(7.8, -10.);
                p.line_to(7.8, -4.3);
                p.line_to(2., -4.3);
            }
            Self::ShutDown => unreachable!(),
        }
        let Some(path) = p.finish() else {
            return;
        };
        let mut paint = Paint::default();
        paint.set_color_rgba8(color[0], color[1], color[2], color[3]);
        paint.anti_alias = true;
        let stroke = Stroke {
            width: 1.8,
            line_cap: LineCap::Round,
            line_join: LineJoin::Round,
            ..Stroke::default()
        };
        let transform = hyprdeck_core::popup::raster_transform()
            .pre_translate(center.x, center.y)
            .pre_scale(scale, scale);
        canvas.stroke_path(&path, &paint, &stroke, transform, None);
    }
}

/// Popup content for the power module — a vertical list of session actions.
pub struct PowerPopup {
    items: Vec<PowerPopupItem>,
    hovered_index: Option<usize>,
    details: Option<QuickPowerDetails>,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum PowerFocus {
    #[default]
    Profile,
    GpuWatts,
    GpuBusy,
    None,
}

struct QuickPowerDetails {
    profiles: PowerProfiles,
    usage: PowerUsage,
}

impl PowerPopup {
    pub fn new(commands: &PowerCommands) -> Self {
        Self {
            items: vec![
                PowerPopupItem {
                    label: "Lock Screen",
                    short_label: "LOCK",
                    icon: PowerIcon::Lock,
                    command: commands.lock.clone(),
                },
                PowerPopupItem {
                    label: "Log Out",
                    short_label: "LOGOUT",
                    icon: PowerIcon::LogOut,
                    command: commands.logout.clone(),
                },
                PowerPopupItem {
                    label: "Suspend",
                    short_label: "SLEEP",
                    icon: PowerIcon::Suspend,
                    command: commands.suspend.clone(),
                },
                PowerPopupItem {
                    label: "Reboot",
                    short_label: "REBOOT",
                    icon: PowerIcon::Reboot,
                    command: commands.reboot.clone(),
                },
                PowerPopupItem {
                    label: "Shut Down",
                    short_label: "OFF",
                    icon: PowerIcon::ShutDown,
                    command: commands.shutdown.clone(),
                },
            ],
            hovered_index: None,
            details: None,
        }
    }

    pub(crate) fn with_profiles(mut self, rate: Option<f64>) -> Self {
        self.details = Some(QuickPowerDetails {
            profiles: PowerProfiles::default(),
            usage: PowerUsage::new(rate),
        });
        self
    }

    pub(crate) fn focus_label(&self, focus: PowerFocus) -> Option<String> {
        let details = self.details.as_ref()?;
        match focus {
            PowerFocus::Profile => Some(details.profiles.focus_label().into()),
            PowerFocus::GpuWatts => Some(details.usage.focus_label(false)),
            PowerFocus::GpuBusy => Some(details.usage.focus_label(true)),
            PowerFocus::None => None,
        }
    }

    pub(crate) fn update_for_drawer(&mut self, expanded: bool, focus: PowerFocus) -> bool {
        let Some(details) = &mut self.details else {
            return false;
        };
        ((expanded || focus == PowerFocus::Profile) && details.profiles.update())
            | ((expanded || matches!(focus, PowerFocus::GpuWatts | PowerFocus::GpuBusy))
                && details.usage.update())
    }

    fn action(&self, index: usize) -> PopupEventResult {
        let parts: Vec<_> = self.items[index].command.split_whitespace().collect();
        if let Some((program, args)) = parts.split_first() {
            return PopupEventResult::Action(Action::Exec {
                command: program.to_string(),
                args: args.iter().map(|s| s.to_string()).collect(),
            });
        }
        PopupEventResult::Ignored
    }

    pub(crate) fn grid_cell(&self, bounds: Rect, index: usize) -> Rect {
        let count = self.items.len() as f32;
        let gap = 6.;
        let side = ((bounds.width - gap * (count - 1.)) / count)
            .floor()
            .min(bounds.height)
            .max(0.);
        let used = side * count + gap * (count - 1.);
        let x = bounds.x + ((bounds.width - used) / 2.).floor().max(0.);
        Rect::new(x + index as f32 * (side + gap), bounds.y, side, side)
    }

    pub(crate) fn render_grid(
        &self,
        canvas: &mut Pixmap,
        theme: &ThemeContext,
        bounds: Rect,
        hovered: Option<usize>,
    ) {
        for (i, item) in self.items.iter().enumerate() {
            let cell = self.grid_cell(bounds, i);
            if cell.width <= 0. {
                continue;
            }
            let ink = render_utils::paint_control(
                canvas,
                cell,
                theme,
                render_utils::ControlRole::Secondary,
                hovered == Some(i),
                false,
            );
            let label_height = (cell.height * 0.29).min(20.);
            let icon_size = (cell.width * 0.55).min(32.);
            let icon = Rect::new(
                cell.center().x - icon_size / 2.,
                cell.y + (cell.height - label_height - icon_size) / 2.,
                icon_size,
                icon_size,
            );
            item.icon.render(canvas, icon, ink);
            render_utils::draw_text_centered(
                canvas,
                item.short_label,
                Rect::new(
                    cell.x + 2.,
                    cell.y + cell.height - label_height - 4.,
                    (cell.width - 4.).max(0.),
                    label_height,
                ),
                &theme.fonts.family,
                (cell.width / 5.4).min(13.),
                theme.colors.drawer.foreground,
            );
        }
    }

    pub(crate) fn handle_grid(
        &self,
        point: hyprdeck_core::Point,
        bounds: Rect,
    ) -> PopupEventResult {
        self.grid_index(point, bounds)
            .map_or(PopupEventResult::Ignored, |index| self.action(index))
    }

    pub(crate) fn grid_index(&self, point: Point, bounds: Rect) -> Option<usize> {
        (0..self.items.len()).find(|&i| {
            let cell = self.grid_cell(bounds, i);
            cell.width > 0. && cell.contains(point)
        })
    }
}

const ITEM_HEIGHT: f32 = 36.0;
const DETAILS_GAP: f32 = 8.;

fn profile_bounds(bounds: Rect) -> Rect {
    Rect::new(
        bounds.x + 5.,
        bounds.y,
        (bounds.width - 10.).max(0.),
        PowerProfiles::HEIGHT,
    )
}

fn usage_bounds(bounds: Rect) -> Rect {
    let profile = profile_bounds(bounds);
    Rect::new(
        profile.x,
        profile.y + profile.height + DETAILS_GAP,
        profile.width,
        PowerUsage::HEIGHT,
    )
}

impl PopupContent for PowerPopup {
    fn desired_size(&self, _theme: &ThemeContext) -> Size {
        let height = if self.details.is_some() {
            PowerProfiles::HEIGHT + DETAILS_GAP + PowerUsage::HEIGHT
        } else {
            self.items.len() as f32 * ITEM_HEIGHT + 12.
        };
        Size::new(200.0, height)
    }

    fn render(&self, canvas: &mut Pixmap, theme: &ThemeContext, bounds: Rect) {
        let font_size = 13.0;
        if let Some(details) = &self.details {
            details
                .profiles
                .render(canvas, theme, profile_bounds(bounds));
            details.usage.render(canvas, theme, usage_bounds(bounds));
            return;
        }

        for (i, item) in self.items.iter().enumerate() {
            let item_rect = Rect::new(
                bounds.x,
                bounds.y + 6.0 + i as f32 * ITEM_HEIGHT,
                bounds.width,
                ITEM_HEIGHT,
            );

            // Hover highlight
            if Some(i) == self.hovered_index {
                render_utils::paint_hover(canvas, item_rect, theme, 6.);
            }

            // Icon (left-aligned in a 32px column)
            let icon_rect = Rect::new(item_rect.x, item_rect.y, 32.0, ITEM_HEIGHT);
            item.icon
                .render(canvas, icon_rect.inset(4., 6., 4., 6.), theme.colors.accent);

            // Label
            let label_rect = Rect::new(
                item_rect.x + 32.0,
                item_rect.y,
                item_rect.width - 32.0,
                ITEM_HEIGHT,
            );
            render_utils::draw_text(
                canvas,
                item.label,
                label_rect,
                &theme.fonts.family,
                font_size,
                theme.colors.foreground,
            );
        }
    }

    fn handle_event(&mut self, event: &InputEvent, bounds: Rect) -> PopupEventResult {
        if let Some(details) = &mut self.details {
            return if details.profiles.handle_event(event, profile_bounds(bounds))
                | details.usage.handle_event(event, usage_bounds(bounds))
            {
                PopupEventResult::Handled
            } else {
                PopupEventResult::Ignored
            };
        }
        match event {
            InputEvent::MouseMove { x, y } => {
                let relative_y = y - (bounds.y + 6.0);
                let index = (relative_y / ITEM_HEIGHT) as usize;
                let in_bounds = *x >= bounds.x && *x < bounds.x + bounds.width && relative_y >= 0.0;
                let new_hover = if in_bounds && index < self.items.len() {
                    Some(index)
                } else {
                    None
                };
                if new_hover != self.hovered_index {
                    self.hovered_index = new_hover;
                    return PopupEventResult::Handled;
                }
                PopupEventResult::Ignored
            }
            InputEvent::MousePress {
                x,
                y,
                button: MouseButton::Left,
            } => {
                let relative_y = y - (bounds.y + 6.0);
                let index = (relative_y / ITEM_HEIGHT) as usize;
                let in_bounds = *x >= bounds.x && *x < bounds.x + bounds.width && relative_y >= 0.0;
                if in_bounds && index < self.items.len() {
                    return self.action(index);
                }
                PopupEventResult::Ignored
            }
            _ => PopupEventResult::Ignored,
        }
    }

    fn update(&mut self) -> bool {
        self.update_for_drawer(true, PowerFocus::None)
    }

    fn pointer_left(&mut self) -> bool {
        self.hovered_index.take().is_some()
            | self.details.as_mut().is_some_and(|details| {
                details.profiles.pointer_left() | details.usage.pointer_left()
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn module_id_is_power() {
        let m = PowerModule::new(PowerConfig::default());
        assert_eq!(m.id(), "power");
    }

    #[test]
    fn has_popup_is_true() {
        let m = PowerModule::new(PowerConfig::default());
        assert!(m.has_popup());
    }

    #[test]
    fn popup_content_returns_some() {
        let m = PowerModule::new(PowerConfig::default());
        assert!(m.popup_content().is_some());
    }

    #[test]
    fn power_popup_has_five_items() {
        let popup = PowerPopup::new(&PowerCommands::default());
        assert_eq!(popup.items.len(), 5);
    }

    #[test]
    fn compact_grid_is_one_row_of_equal_square_command_targets() {
        let popup = PowerPopup::new(&PowerCommands {
            lock: "fixture lock".into(),
            logout: "fixture logout".into(),
            suspend: "fixture suspend".into(),
            reboot: "fixture reboot".into(),
            shutdown: "fixture shutdown".into(),
        });
        for width in [324., 194.] {
            let bounds = Rect::new(30., 10., width, 56.);
            let mut previous: Option<Rect> = None;
            for (i, expected) in ["lock", "logout", "suspend", "reboot", "shutdown"]
                .into_iter()
                .enumerate()
            {
                let cell = popup.grid_cell(bounds, i);
                assert_eq!((cell.y, cell.width), (bounds.y, cell.height));
                assert!(cell.width >= 32.);
                assert!(cell.x >= bounds.x && cell.x + cell.width <= bounds.x + bounds.width);
                if let Some(last) = previous {
                    assert_eq!(cell.width, last.width);
                    let gap = Point::new((last.x + last.width + cell.x) / 2., cell.center().y);
                    assert!(matches!(
                        popup.handle_grid(gap, bounds),
                        PopupEventResult::Ignored
                    ));
                }
                assert!(matches!(
                    popup.handle_grid(cell.center(), bounds),
                    PopupEventResult::Action(Action::Exec { command, args }) if command == "fixture" && args == [expected]
                ));
                previous = Some(cell);
            }
        }
    }

    #[test]
    fn embedded_details_do_not_dispatch_duplicate_standalone_actions() {
        let commands = PowerCommands {
            lock: "lock-test".into(),
            ..Default::default()
        };
        let mut standalone = PowerPopup::new(&commands);
        let mut details = PowerPopup::new(&commands).with_profiles(None);
        let bounds = Rect::new(0., 0., 356., 210.);
        let click = InputEvent::MousePress {
            x: 50.,
            y: 16.,
            button: MouseButton::Left,
        };
        assert!(matches!(
            standalone.handle_event(&click, bounds),
            PopupEventResult::Action(Action::Exec { command, .. }) if command == "lock-test"
        ));
        for y in [16., 55., 91., 127., 163.] {
            let click = InputEvent::MousePress {
                x: 50.,
                y,
                button: MouseButton::Left,
            };
            assert!(matches!(
                details.handle_event(&click, bounds),
                PopupEventResult::Ignored
            ));
        }
        assert!(matches!(
            details.handle_grid(Point::new(details.grid_cell(Rect::new(0., 0., 324., 68.), 0).center().x, 30.), Rect::new(0., 0., 324., 68.)),
            PopupEventResult::Action(Action::Exec { command, .. }) if command == "lock-test"
        ));
    }

    #[test]
    fn default_commands_are_reasonable() {
        let cmds = PowerCommands::default();
        assert!(cmds.shutdown.contains("poweroff") || cmds.shutdown.contains("shutdown"));
        assert!(cmds.reboot.contains("reboot"));
        assert!(cmds.logout.contains("exit") || cmds.logout.contains("logout"));
        assert!(!cmds.lock.is_empty());
        assert!(!cmds.suspend.is_empty());
    }

    #[test]
    fn popup_desired_size_is_nonzero() {
        use hyprdeck_core::{ColorPalette, FontConfig, Padding, ResolvedModuleStyles};
        let theme = ThemeContext {
            colors: ColorPalette {
                drawer: Default::default(),
                background: [30, 30, 30, 230],
                foreground: [255, 255, 255, 255],
                accent: [80, 160, 255, 255],
                urgent: [255, 80, 80, 255],
                separator: [128, 128, 128, 128],
            },
            fonts: FontConfig {
                family: "sans-serif".into(),
                size: 13.0,
                bold_family: None,
                mono_family: None,
            },
            padding: Padding::default(),
            border_radius: 4.0,
            opacity: 1.0,
            icon_slot_size: 24.0,
            icon_padding: 2.0,
            verbose_text_padding: 4.0,
            module_styles: ResolvedModuleStyles::default(),
        };
        let popup = PowerPopup::new(&PowerCommands::default());
        let size = popup.desired_size(&theme);
        assert!(size.width > 0.0);
        assert!(size.height > 0.0);
    }
}

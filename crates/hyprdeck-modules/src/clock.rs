//! Digital clock module — displays the current time.
//!
//! Format is a `strftime`-compatible string (via [`chrono::format`]).
//! `update()` returns `true` only when the formatted string changes, so a
//! `"%H:%M"` format (no seconds) triggers redraws once per minute.

use chrono::{DateTime, FixedOffset, Local, TimeZone as _, Timelike};
use serde::Deserialize;

use hyprdeck_core::{
    ConfigField, ConfigFieldType, EventResult, InputEvent, ModuleConfigSchema, PanelModule, Pixmap,
    Point, PopupContent, PopupEventResult, Rect, Size, ThemeContext, UpdateContext,
};

use crate::render_utils;

/// Configuration for the digital clock module.
#[derive(Debug, Deserialize)]
pub struct ClockConfig {
    /// `strftime`-compatible format string.
    #[serde(default = "default_format")]
    pub format: String,
    /// Show a second time zone below the primary clock.
    #[serde(default)]
    pub secondary_timezone: Option<String>,
}

fn default_format() -> String {
    "%H:%M".to_owned()
}

impl Default for ClockConfig {
    fn default() -> Self {
        ClockConfig {
            format: default_format(),
            secondary_timezone: None,
        }
    }
}

/// Runtime state for the clock module.
pub struct ClockModule {
    config: ClockConfig,
    grouped: bool,
    /// Formatted time string cached from the last update tick.
    cached_text: String,
    /// Stable representative string used for width estimation in `desired_size`.
    width_sample: String,
}

impl ClockModule {
    pub fn new(config: ClockConfig) -> Self {
        let width_sample = make_width_sample(&config.format);
        ClockModule {
            config,
            grouped: false,
            cached_text: String::new(),
            width_sample,
        }
    }

    pub(crate) fn new_time_details(config: ClockConfig) -> Self {
        let mut clock = Self::new(config);
        clock.grouped = true;
        clock
    }
}

/// Format a fixed reference time with `fmt` to get a stable representative
/// string for width calculations (avoids jitter as digits change).
fn make_width_sample(fmt: &str) -> String {
    // 2000-01-20 20:30:00 — wide digits in common positions.
    match chrono::Local.with_ymd_and_hms(2000, 1, 20, 20, 30, 0) {
        chrono::LocalResult::Single(dt) => dt.format(fmt).to_string(),
        _ => "00:00 PM".to_owned(),
    }
}

impl ClockModule {
    fn panel_font<'a>(&self, theme: &'a ThemeContext, available_height: f32) -> (&'a str, f32) {
        if self.grouped {
            render_utils::top_bar_readout_font(theme)
        } else {
            (
                theme
                    .fonts
                    .bold_family
                    .as_deref()
                    .unwrap_or(&theme.fonts.family),
                render_utils::effective_font_size(available_height, theme.fonts.size),
            )
        }
    }
}

impl PanelModule for ClockModule {
    fn id(&self) -> &str {
        "clock"
    }

    fn desired_size(&self, theme: &ThemeContext) -> Size {
        let sample = if self.width_sample.is_empty() {
            "00:00"
        } else {
            &self.width_sample
        };
        let h = if self.grouped {
            theme.icon_slot_size
        } else {
            theme.fonts.size + theme.padding.top + theme.padding.bottom
        };
        let (font, font_size) = self.panel_font(theme, h);
        let w = render_utils::measure_text_line(sample, font, font_size).ceil()
            + theme.padding.left
            + theme.padding.right;
        Size::new(w, h)
    }

    fn update(&mut self, ctx: &UpdateContext<'_>) -> bool {
        let new_text = ctx.now.format(&self.config.format).to_string();
        if new_text != self.cached_text {
            self.cached_text = new_text;
            true
        } else {
            false
        }
    }

    fn render(&self, canvas: &mut Pixmap, theme: &ThemeContext, bounds: Rect) {
        let (font, font_size) = self.panel_font(theme, bounds.height);
        render_utils::draw_text_centered(
            canvas,
            &self.cached_text,
            bounds,
            font,
            font_size,
            if self.grouped {
                theme.colors.drawer.accent
            } else {
                theme.colors.foreground
            },
        );
    }

    fn handle_event(&mut self, _event: &InputEvent, _bounds: Rect) -> EventResult {
        EventResult::Ignored
    }

    fn has_popup(&self) -> bool {
        tracing::debug!("{} has_popup called → true", self.id());
        true
    }

    fn popup_content(&self) -> Option<Box<dyn PopupContent>> {
        tracing::debug!("{} popup_content called", self.id());
        Some(Box::new(ClockPopup::new(self.grouped, &self.config.format)))
    }

    fn config_schema(&self) -> ModuleConfigSchema {
        ModuleConfigSchema {
            module_id: self.id().to_owned(),
            fields: vec![
                ConfigField {
                    key: "format".to_owned(),
                    label: "Time format".to_owned(),
                    description: "strftime format string, e.g. \"%H:%M\" or \"%I:%M %p\"."
                        .to_owned(),
                    field_type: ConfigFieldType::Text {
                        default: default_format(),
                    },
                },
                ConfigField {
                    key: "secondary_timezone".to_owned(),
                    label: "Secondary time zone".to_owned(),
                    description: "Optional IANA time-zone name shown below the primary clock."
                        .to_owned(),
                    field_type: ConfigFieldType::Text {
                        default: String::new(),
                    },
                },
            ],
        }
    }
}

// ── Clock popup ───────────────────────────────────────────────────────────────

/// The Clock card shares one time sample between its digital and analog faces.
pub struct ClockPopup {
    now: DateTime<Local>,
    group: Option<std::sync::Arc<crate::time_details::GroupObserver>>,
    observer_time: Option<(DateTime<FixedOffset>, String)>,
    grouped: bool,
    format: String,
}

impl ClockPopup {
    fn new(grouped: bool, format: &str) -> Self {
        Self {
            now: Local::now(),
            group: crate::time_details::drawer_observer(),
            observer_time: None,
            grouped,
            format: if grouped && format != "%H:%M" {
                format.into()
            } else {
                "%H:%M:%S".into()
            },
        }
    }

    fn shown_time(&self) -> DateTime<FixedOffset> {
        self.observer_time
            .as_ref()
            .map_or_else(|| self.now.fixed_offset(), |(time, _)| *time)
    }

    fn digits(&self) -> String {
        use std::fmt::Write as _;
        let mut digits = String::new();
        if write!(&mut digits, "{}", self.shown_time().format(&self.format)).is_err() {
            digits = self.shown_time().format("%H:%M:%S").to_string();
        }
        if self.grouped {
            space_time_colons(&digits)
        } else {
            digits
        }
    }
}

fn space_time_colons(digits: &str) -> String {
    // A sixth of an em is about half a normal space in the panel's fonts.
    // Do not touch punctuation such as the colon in "Local: 9:30 PM".
    let mut out = String::with_capacity(digits.len());
    let mut start = 0;
    for (colon, _) in digits.match_indices(':') {
        let left = digits[start..colon].trim_end_matches([' ', '\t']);
        let right = digits[colon + 1..].trim_start_matches([' ', '\t']);
        if left.as_bytes().last().is_some_and(u8::is_ascii_digit)
            && right.as_bytes().first().is_some_and(u8::is_ascii_digit)
        {
            out.push_str(left);
            out.push_str("\u{2006}:\u{2006}");
            start = digits.len() - right.len();
        }
    }
    out.push_str(&digits[start..]);
    out
}

fn on_dial(center: Point, length: f32, revolutions: f32) -> Point {
    let (x, y) = (revolutions * std::f32::consts::TAU).sin_cos();
    Point::new(center.x + length * x, center.y - length * y)
}

fn hands(time: impl Timelike) -> [f32; 3] {
    let seconds = time.second() as f32 / 60.;
    let minutes = (time.minute() as f32 + seconds) / 60.;
    let hours = ((time.hour() % 12) as f32 + minutes) / 12.;
    [hours, minutes, seconds]
}

fn draw_dial(
    theme: &ThemeContext,
    canvas: &mut Pixmap,
    center: Point,
    radius: f32,
    accent: [u8; 4],
    time: impl Timelike,
) {
    use render_utils::{dim_color, draw_line, fill_circle};
    fill_circle(canvas, center, radius, dim_color(accent, 0.7));
    fill_circle(
        canvas,
        center,
        (radius - 1.1).max(0.),
        theme.colors.drawer.background,
    );

    for mark in 0..60 {
        let (inner, color, width) = match mark {
            v if v % 15 == 0 => (0.75, accent, 2.),
            v if v % 5 == 0 => (0.80, dim_color(accent, 0.75), 1.3),
            _ => (0.89, dim_color(accent, 0.38), 0.8),
        };
        let angle = mark as f32 / 60.;
        draw_line(
            canvas,
            on_dial(center, radius * inner, angle),
            on_dial(center, radius * 0.94, angle),
            color,
            width,
        );
    }
    let [hour, minute, second] = hands(time);
    for (angle, length, width, color) in [
        (hour, 0.49, 3.2, theme.colors.drawer.foreground),
        (minute, 0.69, 2.3, accent),
        (second, 0.79, 1., dim_color(accent, 0.75)),
    ] {
        draw_line(
            canvas,
            center,
            on_dial(center, radius * length, angle),
            color,
            width,
        );
    }
    fill_circle(canvas, center, 3.3, accent);
}

impl PopupContent for ClockPopup {
    fn desired_size(&self, _theme: &ThemeContext) -> Size {
        Size::new(240., if self.grouped { 144. } else { 80. })
    }

    fn render(&self, canvas: &mut Pixmap, theme: &ThemeContext, bounds: Rect) {
        let bold = theme
            .fonts
            .bold_family
            .as_deref()
            .unwrap_or(&theme.fonts.family);
        let digits = self.digits();
        let timezone = if let Some((now, zone)) = &self.observer_time {
            format!("{zone} (UTC{})", now.format("%:z"))
        } else {
            self.now.format("%Z (UTC%:z)").to_string()
        };
        let accent = if self.grouped {
            theme.colors.drawer.accent
        } else {
            theme.colors.foreground
        };
        let mut text = bounds;
        let grouped = self.grouped;
        use crate::time_details::{ClockFocus, draw_focus};
        let focus = match self
            .group
            .as_ref()
            .map(|g| g.focus.clock)
            .unwrap_or_default()
        {
            ClockFocus::None => String::new(),
            ClockFocus::Timezone => timezone.clone(),
            ClockFocus::Utc => self
                .group
                .as_ref()
                .and_then(|g| chrono::DateTime::from_timestamp(g.utc(), 0))
                .unwrap_or_else(chrono::Utc::now)
                .format("%H:%M UTC")
                .to_string(),
        };
        if grouped {
            // The heading occupies the left column, not a separate card row.
            // Start the dial at the top of the child, inside the card's inset.
            let right_width = bounds.width * 0.41;
            let top = if focus.is_empty() { 1. } else { 26. };
            let radius = ((right_width - 16.) / 2.).min((bounds.height - top - 3.) / 2.);
            if radius >= 12. {
                let center = Point::new(
                    bounds.x + bounds.width - right_width / 2.,
                    bounds.y + top + radius,
                );
                draw_dial(theme, canvas, center, radius, accent, self.shown_time());
                text.width -= right_width;
            }
            render_utils::draw_text(
                canvas,
                "Clock",
                Rect::new(text.x + 6., text.y, (text.width - 12.).max(1.), 26.),
                &theme.fonts.family,
                14.,
                accent,
            );
            draw_focus(
                canvas,
                theme,
                Rect::new(bounds.x + 67., bounds.y, (bounds.width - 73.).max(0.), 26.),
                &focus,
                theme.colors.drawer.muted,
            );
        }
        let text_mid = bounds.y + bounds.height / 2. + if grouped { 10. } else { 0. };
        let size = if grouped { 38. } else { 30. };
        let digit_size = fit_text(&digits, bold, size, text.width - 14.);
        render_utils::draw_text_centered(
            canvas,
            &digits,
            Rect::new(text.x, text_mid - 39., text.width, 50.),
            bold,
            digit_size,
            accent,
        );
        let timezone_size = fit_text(&timezone, &theme.fonts.family, 12., text.width - 6.);
        render_utils::draw_text_centered(
            canvas,
            &timezone,
            Rect::new(
                text.x,
                text_mid + if grouped { 16. } else { 10. },
                text.width,
                24.,
            ),
            &theme.fonts.family,
            timezone_size,
            render_utils::dim_color(theme.colors.foreground, 0.7),
        );
    }

    fn handle_event(&mut self, _event: &InputEvent, _bounds: Rect) -> PopupEventResult {
        PopupEventResult::Ignored
    }

    fn update(&mut self) -> bool {
        if let Some(group) = &self.group
            && let Some((observer, _)) = group.snapshot()
        {
            let (now, zone) = observer.civil_time(group.utc());
            let changed = self.observer_time.as_ref().is_none_or(|(previous, label)| {
                previous.timestamp() != now.timestamp()
                    || previous.offset() != now.offset()
                    || *label != zone
            });
            if changed {
                self.observer_time = Some((now, zone));
            }
            return changed;
        }
        let now = Local::now();
        if now.timestamp() == self.now.timestamp() {
            return false;
        }
        self.now = now;
        true
    }
}

fn fit_text(text: &str, font: &str, size: f32, available_width: f32) -> f32 {
    let measured = render_utils::measure_text_line(text, font, size).max(1.);
    size * (available_width / measured).clamp(0.2, 1.)
}

#[cfg(test)]
mod tests {
    use super::*;
    use hyprdeck_core::{ColorPalette, FontConfig, HyprState, Padding};

    fn theme() -> ThemeContext {
        use hyprdeck_core::ResolvedModuleStyles;
        ThemeContext {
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
                size: 14.0,
                bold_family: None,
                mono_family: None,
            },
            padding: Padding {
                top: 4.0,
                right: 8.0,
                bottom: 4.0,
                left: 8.0,
            },
            border_radius: 4.0,
            opacity: 1.0,
            icon_slot_size: 24.0,
            icon_padding: 2.0,
            verbose_text_padding: 4.0,
            module_styles: ResolvedModuleStyles::default(),
        }
    }

    #[test]
    fn grouped_readout_spaces_colons_and_preserves_configured_12_hour_time() {
        let now = Local.with_ymd_and_hms(2026, 12, 8, 21, 30, 15).unwrap();
        let mut popup = ClockPopup::new(true, "%I:%M %p");
        popup.now = now;
        assert_eq!(popup.digits(), "09\u{2006}:\u{2006}30 PM");
        let mut popup = ClockPopup::new(true, "%H:%M");
        popup.now = now;
        assert_eq!(popup.digits(), "21\u{2006}:\u{2006}30\u{2006}:\u{2006}15");

        let mut popup = ClockPopup::new(true, "Local: %H : %M");
        popup.now = now;
        assert_eq!(popup.digits(), "Local: 21\u{2006}:\u{2006}30");

        let mut popup = ClockPopup::new(false, "%I:%M %p");
        popup.now = now;
        assert_eq!(popup.digits(), "21:30:15");
    }

    #[test]
    fn grouped_clock_renders_top_aligned_dial_and_separate_lines_at_native_density() {
        use hyprdeck_core::popup::PopupState;

        let theme = theme();
        let bounds = Rect::new(0., 0., 376., 144.);
        let now = Local.with_ymd_and_hms(2026, 12, 8, 21, 30, 15).unwrap();
        for format in ["%H:%M", "%I:%M %p", "Local: %H:%M"] {
            let mut clock = ClockPopup::new(true, format);
            clock.now = now;
            let mut popup = PopupState::new();
            // Clock is painted directly by the 1x sidebar, without the
            // standalone popup’s presentation zoom.
            popup.content = Some(Box::new(clock));

            for scale in [1_i32, 2] {
                popup.set_buffer_scale(scale);
                popup.dirty = true;
                let scale = scale as u32;
                let mut canvas = Pixmap::new(376 * scale, 144 * scale).unwrap();
                popup.render(&mut canvas, &theme, bounds);
                let lit = |x: u32, y: u32| canvas.pixel(x, y).unwrap().alpha() > 20;
                let row_has_ink =
                    |y: u32, x1: u32, x2: u32| (x1 * scale..x2 * scale).any(|x| lit(x, y));
                let msg = format!("{format} at {scale}x");
                assert!(
                    (scale..4 * scale).any(|y| row_has_ink(y, 280, 320)),
                    "dial does not start at the top inset: {msg}"
                );
                assert!(
                    (4 * scale..24 * scale).any(|y| row_has_ink(y, 5, 66)),
                    "heading missing alongside dial: {msg}"
                );
                let last_digit_row = (28 * scale..94 * scale)
                    .rev()
                    .find(|&y| row_has_ink(y, 0, 222))
                    .expect("missing digital readout");
                let first_zone_row = (94 * scale..135 * scale)
                    .find(|&y| row_has_ink(y, 0, 222))
                    .expect("missing UTC readout");
                assert!(
                    first_zone_row - last_digit_row >= 17 * scale,
                    "insufficient padding before UTC line: {msg}"
                );
                assert!(
                    (28 * scale..135 * scale).all(|y| !row_has_ink(y, 222, 229)),
                    "readout overlaps dial column: {msg}"
                );
            }
        }
    }

    #[test]
    fn analog_hands_match_wall_clock_and_turn_clockwise() {
        let [hour, minute, second] = hands(chrono::NaiveTime::from_hms_opt(21, 30, 15).unwrap());
        assert!((hour - 9.504166 / 12.).abs() < 1e-6);
        assert!((minute - 0.5041667).abs() < 1e-6);
        assert_eq!(second, 0.25);
        let right = on_dial(Point::new(10., 10.), 5., second);
        assert!((right.x - 15.).abs() < 1e-6 && (right.y - 10.).abs() < 1e-6);
    }

    #[test]
    fn default_format_is_hhmm() {
        assert_eq!(default_format(), "%H:%M");
    }

    #[test]
    fn desired_size_is_nonzero() {
        let m = ClockModule::new(ClockConfig::default());
        let sz = m.desired_size(&theme());
        assert!(sz.width > 0.0, "width should be > 0");
        assert!(sz.height > 0.0, "height should be > 0");
    }

    #[test]
    fn update_returns_true_when_text_changes() {
        let mut m = ClockModule::new(ClockConfig {
            format: "%S".to_owned(),
            secondary_timezone: None,
        });
        let state = HyprState::default();
        let ctx1 = UpdateContext {
            now: chrono::Local.with_ymd_and_hms(2000, 1, 1, 0, 0, 0).unwrap(),
            hypr_state: &state,
            output_name: "",
        };
        assert!(m.update(&ctx1), "first update should always return true");
        // Same second — no change.
        assert!(!m.update(&ctx1), "same second should return false");
    }

    #[test]
    fn update_returns_false_when_minute_unchanged_without_seconds() {
        let mut m = ClockModule::new(ClockConfig::default()); // "%H:%M"
        let state = HyprState::default();
        let t1 = chrono::Local
            .with_ymd_and_hms(2000, 1, 1, 12, 30, 0)
            .unwrap();
        let t2 = chrono::Local
            .with_ymd_and_hms(2000, 1, 1, 12, 30, 45)
            .unwrap();
        let ctx1 = UpdateContext {
            now: t1,
            hypr_state: &state,
            output_name: "",
        };
        let ctx2 = UpdateContext {
            now: t2,
            hypr_state: &state,
            output_name: "",
        };
        assert!(m.update(&ctx1));
        assert!(!m.update(&ctx2), "same H:M should not trigger redraw");
    }

    #[test]
    fn handle_event_always_ignored() {
        let mut m = ClockModule::new(ClockConfig::default());
        let result = m.handle_event(
            &InputEvent::MousePress {
                x: 0.0,
                y: 0.0,
                button: hyprdeck_core::MouseButton::Left,
            },
            Rect::new(0.0, 0.0, 100.0, 32.0),
        );
        assert!(matches!(result, EventResult::Ignored));
    }

    #[test]
    fn config_schema_contains_expected_keys() {
        let m = ClockModule::new(ClockConfig::default());
        let schema = m.config_schema();
        let keys: Vec<&str> = schema.fields.iter().map(|f| f.key.as_str()).collect();
        assert!(keys.contains(&"format"));
        assert!(keys.contains(&"secondary_timezone"));
    }
}

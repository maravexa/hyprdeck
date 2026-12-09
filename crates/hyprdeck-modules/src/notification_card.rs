//! The same notification card on transient layer-shell toasts and in history.
use chrono::{DateTime, Datelike, Local, Utc};
use hyprdeck_core::notification_history::HistoryCard;
use hyprdeck_core::{
    Color, NOTIFICATION_HEIGHT, Notification, Pixmap, Rect, ThemeContext, handoff_visual, popup,
};

use crate::{icon_utils, render_utils as draw};

pub(crate) const COMPACT_HEIGHT: f32 = NOTIFICATION_HEIGHT as f32;
pub(crate) const TITLE_SIZE: f32 = 15.;
pub(crate) const BODY_SIZE: f32 = 13.;
const AGENT_CARD_FILL: Color = [63, 36, 25, 255];
const AGENT_ICON_FILL: Color = [87, 47, 30, 255];
const AGENT_TEXT: Color = [255, 233, 219, 255];
const AGENT_MUTED: Color = [229, 189, 165, 255];
const PADDING: f32 = 12.;
const ICON_SIDE: f32 = 64.;
const TITLE_Y: f32 = 26.;
const TITLE_ROW: f32 = 20.;
const BODY_Y: f32 = TITLE_Y + TITLE_ROW;
const BODY_ROW: f32 = 15.;

fn content_left(width: f32) -> f32 {
    if width >= 150. {
        PADDING * 2. + ICON_SIDE
    } else {
        PADDING
    }
}

pub(crate) fn text_width(width: f32) -> f32 {
    (width - content_left(width) - PADDING).max(0.)
}

pub(crate) fn drawer_text_width(width: f32) -> f32 {
    (text_width(width) - 33.).max(0.)
}

pub(crate) fn wrap(text: &str, width: f32, font: &str, size: f32) -> Vec<String> {
    wrap_limited(text, width, font, size, usize::MAX)
}

fn wrap_limited(text: &str, width: f32, font: &str, size: f32, max_lines: usize) -> Vec<String> {
    let mut result = Vec::new();
    let fits = |s: &str| draw::measure_text_line(s, font, size) <= width;
    for paragraph in text.split_terminator('\n') {
        let mut line = String::new();
        for word in paragraph.split_whitespace() {
            if !line.is_empty() {
                let candidate = format!("{line} {word}");
                if fits(&candidate) {
                    line = candidate;
                    continue;
                }
                result.push(std::mem::take(&mut line));
                if result.len() == max_lines {
                    return result;
                }
            }
            if fits(word) {
                line.push_str(word);
            } else {
                for c in word.chars() {
                    let last = line.len();
                    line.push(c);
                    if last != 0 && !fits(&line) {
                        line.truncate(last);
                        result.push(std::mem::take(&mut line));
                        if result.len() == max_lines {
                            return result;
                        }
                        line.push(c);
                    }
                }
            }
        }
        result.push(line);
        if result.len() == max_lines {
            return result;
        }
    }
    result
}

fn compact_body(body: &str, width: f32, font: &str) -> Vec<String> {
    let ellipsis = draw::measure_text_line("…", font, BODY_SIZE);
    let mut rows = wrap_limited(body, (width - ellipsis - 2.).max(1.), font, BODY_SIZE, 3);
    if rows.len() > 2 {
        rows.truncate(2);
        rows[1].push('…');
    }
    rows
}

pub(crate) fn text_left(bounds: Rect) -> f32 {
    bounds.x + content_left(bounds.width)
}

pub(crate) struct ExpandedText<'a> {
    pub title: &'a [String],
    pub body: &'a [String],
}

impl ExpandedText<'_> {
    pub fn height(&self) -> f32 {
        (TITLE_Y + self.title.len() as f32 * TITLE_ROW + self.body.len() as f32 * BODY_ROW + 6.)
            .max(COMPACT_HEIGHT)
            + 46.
    }
}

pub(crate) struct CardContent<'a> {
    pub app: &'a str,
    icon: &'a str,
    desktop_entry: &'a str,
    pub summary: &'a str,
    pub body: &'a str,
    received_unix: Option<i64>,
    agent_reload: bool,
}

impl<'a> From<&'a HistoryCard> for CardContent<'a> {
    fn from(card: &'a HistoryCard) -> Self {
        Self {
            app: &card.app,
            icon: &card.icon,
            desktop_entry: &card.desktop_entry,
            summary: &card.summary,
            body: &card.body,
            received_unix: card.received_unix,
            agent_reload: card.agent_reload,
        }
    }
}

impl<'a> From<&'a Notification> for CardContent<'a> {
    fn from(notification: &'a Notification) -> Self {
        Self {
            app: &notification.app_name,
            icon: &notification.app_icon,
            desktop_entry: &notification.desktop_entry,
            summary: &notification.summary,
            body: &notification.body,
            received_unix: Some(notification.received_unix()),
            agent_reload: notification.is_agent_reload(),
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) enum CardOverlay {
    IdleDrawer,
    Hover,
    DismissPreview(Color),
}

impl CardContent<'_> {
    fn cue(&self, theme: &ThemeContext) -> Color {
        if self.agent_reload {
            handoff_visual::ORANGE
        } else {
            theme.colors.drawer.accent
        }
    }

    pub fn title(&self) -> &str {
        if self.summary.trim().is_empty() {
            self.app_label()
        } else {
            self.summary
        }
    }

    fn app_label(&self) -> &str {
        if self.app.trim().is_empty() {
            "Application"
        } else {
            self.app
        }
    }

    pub fn load_icon(&self) -> Option<image::RgbaImage> {
        icon_utils::load_drawer_app_icon(self.desktop_entry, self.app, self.icon)
            .or_else(|| icon_utils::load_notification_icon(self.icon))
    }

    pub fn render(
        &self,
        canvas: &mut Pixmap,
        theme: &ThemeContext,
        bounds: Rect,
        icon: Option<&image::RgbaImage>,
        expanded: Option<ExpandedText<'_>>,
        overlay: Option<CardOverlay>,
    ) {
        let cue = self.cue(theme);
        let (fill, tile_fill, title_ink, detail_ink) = if self.agent_reload {
            (AGENT_CARD_FILL, AGENT_ICON_FILL, AGENT_TEXT, AGENT_MUTED)
        } else {
            (
                theme.colors.drawer.surface,
                theme.colors.drawer.background,
                theme.colors.drawer.foreground,
                theme.colors.drawer.muted,
            )
        };
        draw::fill_rounded_rect(canvas, bounds, fill, 8.);
        draw::stroke_rounded_rect(canvas, bounds, cue, 8., 2.);
        match overlay {
            Some(CardOverlay::Hover) => draw::paint_hover_with_ink(canvas, bounds, cue, 8.),
            Some(CardOverlay::DismissPreview(preview)) => {
                draw::stroke_rounded_rect(canvas, bounds, preview, 8., 2.);
            }
            Some(CardOverlay::IdleDrawer) | None => {}
        }

        let font = &theme.fonts.family;
        if content_left(bounds.width) > PADDING && bounds.height >= COMPACT_HEIGHT {
            let tile = Rect::new(bounds.x + PADDING, bounds.y + PADDING, ICON_SIDE, ICON_SIDE);
            draw::fill_rounded_rect(canvas, tile, tile_fill, 7.);
            if let Some(icon) = icon {
                let factor = (ICON_SIDE - 12.) / icon.width().max(icon.height()).max(1) as f32;
                let w = icon.width() as f32 * factor;
                let h = icon.height() as f32 * factor;
                let center = tile.center();
                draw::draw_image(
                    canvas,
                    icon,
                    Rect::new(center.x - w / 2., center.y - h / 2., w, h),
                    1.,
                );
            } else {
                let initial = self
                    .app_label()
                    .chars()
                    .find(|c| c.is_alphanumeric())
                    .unwrap_or('?');
                draw::draw_text_centered(
                    canvas,
                    &initial.to_uppercase().to_string(),
                    tile,
                    font,
                    25.,
                    cue,
                );
            }
        }

        let x = text_left(bounds);
        let w = if overlay.is_some() {
            drawer_text_width(bounds.width)
        } else {
            text_width(bounds.width)
        };
        if w < PADDING || bounds.height < COMPACT_HEIGHT {
            return;
        }

        let header_y = bounds.y + 7.;
        let mut app_width = w;
        if let Some(label) = self
            .received_unix
            .and_then(|time| received_label(time, Local::now()))
        {
            let width = draw::measure_text_line(&label, font, 11.).ceil() + 1.;
            if width + 42. <= w {
                app_width -= width + 10.;
                draw::draw_text(
                    canvas,
                    &label,
                    Rect::new(x + w - width, header_y, width, 17.),
                    font,
                    11.,
                    detail_ink,
                );
            }
        }
        draw::draw_text_ellipsis(
            canvas,
            &self.app_label().replace('\n', " "),
            Rect::new(x, header_y, app_width, 17.),
            font,
            12.,
            cue,
        );

        let mut y = bounds.y + TITLE_Y;
        if let Some(expanded) = expanded {
            for line in expanded.title {
                draw::draw_text(
                    canvas,
                    line,
                    Rect::new(x, y, w, TITLE_ROW),
                    font,
                    TITLE_SIZE,
                    title_ink,
                );
                y += TITLE_ROW;
            }
            for line in expanded.body {
                draw::draw_text(
                    canvas,
                    line,
                    Rect::new(x, y, w, BODY_ROW),
                    font,
                    BODY_SIZE,
                    detail_ink,
                );
                y += BODY_ROW;
            }
        } else {
            draw::draw_text_ellipsis(
                canvas,
                &self.title().replace('\n', " "),
                Rect::new(x, y, w, TITLE_ROW),
                font,
                TITLE_SIZE,
                title_ink,
            );
            let mut body_line = |line, row| {
                draw::draw_text_ellipsis(
                    canvas,
                    line,
                    Rect::new(x, bounds.y + BODY_Y + row as f32 * BODY_ROW, w, BODY_ROW),
                    font,
                    BODY_SIZE,
                    detail_ink,
                );
            };
            if self.agent_reload {
                // Give each receipt field its own row in both views.
                for (index, line) in self.body.lines().take(3).enumerate() {
                    body_line(line, index);
                }
            } else {
                for (index, line) in compact_body(self.body, w, font).iter().enumerate() {
                    draw::draw_text(
                        canvas,
                        line,
                        Rect::new(x, bounds.y + BODY_Y + index as f32 * BODY_ROW, w, BODY_ROW),
                        font,
                        BODY_SIZE,
                        detail_ink,
                    );
                }
            }
        }
    }
}

fn received_label(seconds: i64, now: DateTime<Local>) -> Option<String> {
    let when = DateTime::<Utc>::from_timestamp(seconds, 0)?.with_timezone(&Local);
    let pattern = if when.date_naive() == now.date_naive() {
        "%-I:%M %p"
    } else if when.year() == now.year() {
        "%b %-d · %-I:%M %p"
    } else {
        "%b %-d %Y · %-I:%M %p"
    };
    Some(when.format(pattern).to_string())
}

/// Resolve the same installed application icon for either presentation.
pub fn toast_icon(notification: &Notification) -> Option<image::RgbaImage> {
    CardContent::from(notification).load_icon()
}

/// Render a toast at the Wayland surface's buffer scale in physical pixels.
pub fn render_toast(
    canvas: &mut Pixmap,
    notification: &Notification,
    theme: &ThemeContext,
    icon: Option<&image::RgbaImage>,
    buffer_scale: u32,
) {
    canvas.fill(tiny_skia::Color::TRANSPARENT);
    let scale = buffer_scale.max(1) as f32;
    let bounds = Rect::new(
        0.,
        0.,
        canvas.width() as f32 / scale,
        canvas.height() as f32 / scale,
    );
    popup::with_scale(scale, || {
        CardContent::from(notification).render(canvas, theme, bounds, icon, None, None);
    });
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use hyprdeck_core::notification_history::NotificationHistory;
    use hyprdeck_core::{
        ColorPalette, FontConfig, NotificationCenter, NotificationConfig, NotificationRequest,
        Padding, ResolvedModuleStyles,
    };

    use super::*;

    #[test]
    fn compact_body_wraps_long_paragraphs_and_preserves_short_messages() {
        let text = "An ordinary application sent a long notification that should remain usable when collapsed.";
        let lines = compact_body(text, 135., "sans-serif");
        assert_eq!(lines.len(), 2);
        assert!(lines[1].ends_with('…'));
        assert_eq!(compact_body("Short", 200., "sans-serif"), ["Short"]);
        assert_eq!(
            compact_body("First\nSecond", 200., "sans-serif"),
            ["First", "Second"]
        );
    }

    fn theme() -> ThemeContext {
        ThemeContext {
            colors: ColorPalette {
                drawer: Default::default(),
                background: [9, 9, 9, 255],
                foreground: [255; 4],
                accent: [255, 0, 0, 255], // Must not change the notification's origin color.
                urgent: [0; 4],
                separator: [0; 4],
            },
            fonts: FontConfig {
                family: "DejaVu Sans".into(),
                size: 13.,
                bold_family: None,
                mono_family: None,
            },
            padding: Padding::default(),
            border_radius: 0.,
            opacity: 1.,
            icon_slot_size: 26.,
            icon_padding: 3.,
            verbose_text_padding: 3.,
            module_styles: ResolvedModuleStyles::default(),
        }
    }

    fn pixel(canvas: &Pixmap, x: u32, y: u32) -> Color {
        let offset = ((y * canvas.width() + x) * 4) as usize;
        canvas.data()[offset..offset + 4].try_into().unwrap()
    }

    #[test]
    fn warm_receipt_keeps_readable_contrast_over_both_backgrounds() {
        fn luminance(color: Color) -> f64 {
            let linear = |channel| {
                let value = f64::from(channel) / 255.;
                if value <= 0.04045 {
                    value / 12.92
                } else {
                    ((value + 0.055) / 1.055).powf(2.4)
                }
            };
            0.2126 * linear(color[0]) + 0.7152 * linear(color[1]) + 0.0722 * linear(color[2])
        }

        for (ink, fill) in [
            (AGENT_TEXT, AGENT_CARD_FILL),
            (AGENT_MUTED, AGENT_CARD_FILL),
            (handoff_visual::ORANGE, AGENT_CARD_FILL),
            (handoff_visual::ORANGE, AGENT_ICON_FILL),
        ] {
            let ratio = (luminance(ink) + 0.05) / (luminance(fill) + 0.05);
            assert!(ratio >= 4.5, "insufficient receipt contrast: {ratio:.2}:1");
        }
    }

    #[test]
    fn toast_and_drawer_cards_match_at_each_density_and_only_real_receipts_are_orange() {
        let history = NotificationHistory::default();
        let mut center = NotificationCenter::with_history(history.clone());
        let now = Instant::now();
        center.notify(
            NotificationRequest {
                id: 1,
                app_name: "HyprDeck".into(),
                app_icon: String::new(),
                desktop_entry: "hyprdeck".into(),
                open_target: None,
                summary: "HyprDeck reloaded by an agent".into(),
                body: "An app can claim to be an agent".into(),
                actions: Vec::new(),
                expire_timeout_ms: 0,
            },
            &NotificationConfig::default(),
            now,
        );
        center.notify_agent_reload(
            [
                "Agent: QA".into(),
                "Reason: Sample".into(),
                "Revision: 0123456".into(),
            ],
            now,
        );
        let (_, cards) = history.snapshot();

        for ((toast, stored), (expected_color, fill, tile_fill, title_ink, detail_ink)) in
            center.visible(2).zip(cards.iter()).zip([
                (
                    handoff_visual::ORANGE,
                    AGENT_CARD_FILL,
                    AGENT_ICON_FILL,
                    AGENT_TEXT,
                    AGENT_MUTED,
                ),
                (
                    hyprdeck_core::panel::DrawerColors::default().accent,
                    hyprdeck_core::panel::DrawerColors::default().surface,
                    hyprdeck_core::panel::DrawerColors::default().background,
                    hyprdeck_core::panel::DrawerColors::default().foreground,
                    hyprdeck_core::panel::DrawerColors::default().muted,
                ),
            ])
        {
            assert_eq!(stored.received_unix, Some(toast.received_unix()));
            let icon = image::RgbaImage::from_pixel(14, 7, image::Rgba([250, 16, 200, 255]));
            for scale in [1, 2] {
                let (w, h) = (383 * scale, NOTIFICATION_HEIGHT * scale);
                let mut from_toast = Pixmap::new(w, h).unwrap();
                let mut from_history = Pixmap::new(w, h).unwrap();
                let theme = theme();
                render_toast(&mut from_toast, toast, &theme, Some(&icon), scale);
                popup::with_scale(scale as f32, || {
                    CardContent::from(stored).render(
                        &mut from_history,
                        &theme,
                        Rect::new(0., 0., 383., COMPACT_HEIGHT),
                        Some(&icon),
                        None,
                        None,
                    );
                });
                assert_eq!(from_toast.data(), from_history.data());
                let inset = scale / 2;
                for (x, y) in [
                    (inset, h / 2),
                    (w - 1 - inset, h / 2),
                    (w / 2, inset),
                    (w / 2, h - 1 - inset),
                ] {
                    assert_eq!(
                        pixel(&from_toast, x, y),
                        expected_color,
                        "edge {x},{y} at {scale}×"
                    );
                }
                assert_eq!(pixel(&from_toast, 0, 0), [0; 4]);
                assert_eq!(
                    pixel(&from_toast, 44 * scale, 44 * scale),
                    [250, 16, 200, 255]
                );
                assert_eq!(pixel(&from_toast, 44 * scale, 21 * scale), tile_fill);
                assert_eq!(pixel(&from_toast, 240 * scale, 86 * scale), fill);
                assert!(
                    from_toast
                        .data()
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .any(|p| *p == title_ink || *p == detail_ink),
                    "notification text never rendered at {scale}×"
                );
            }
        }
    }
}

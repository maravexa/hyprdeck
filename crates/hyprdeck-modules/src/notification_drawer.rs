//! Right-edge notification history with an independent toast lifecycle.
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;

use hyprdeck_core::notification_history::{HistoryCard, NotificationHistory};
use hyprdeck_core::{
    EventResult, InputEvent, ModuleConfigSchema, MouseButton, PanelModule, Pixmap, Point,
    PopupContent, PopupEventResult, Rect, Size, ThemeContext, UpdateContext,
};

use crate::notification_card::{
    self as card_ui, BODY_SIZE, COMPACT_HEIGHT as CARD_HEIGHT, CardContent, CardOverlay,
    ExpandedText, TITLE_SIZE, wrap,
};
use crate::quick_controls::status_glyph;
use crate::render_utils as draw;

pub const ID: &str = "notification_history";
const HEADER: f32 = 52.0;
const CARD_GAP: f32 = 8.0;
const MARGIN: f32 = 12.0;
const DISMISS_HIT_WIDTH: f32 = 40.;
const DISMISS_MARK_RADIUS: f32 = 6.;
const DISMISS_INK: [u8; 4] = [255, 164, 169, 255];
const DISMISS_BUTTON: [u8; 4] = [120, 36, 52, 255];
const CLEAR_PREVIEW_BORDER: [u8; 4] = [246, 92, 104, 255];
const PULSE_SECONDS: f32 = 1.65;
const PULSE_FRAME_SECONDS: f32 = 1. / 24.;
const PULSE_DURATION: f32 = 5.;

fn preview_border(seconds: f32) -> [u8; 4] {
    let mut color = CLEAR_PREVIEW_BORDER;
    let wave = (1. + (seconds * std::f32::consts::TAU / PULSE_SECONDS).cos()) / 2.;
    color[3] = (155. + wave * 100.).round() as u8;
    color
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum StatusInk {
    #[default]
    Empty,
    Standard,
    Agent,
}

impl StatusInk {
    fn from_card(card: &HistoryCard) -> Self {
        if card.agent_reload {
            Self::Agent
        } else {
            Self::Standard
        }
    }

    fn color(self, theme: &ThemeContext) -> [u8; 4] {
        match self {
            Self::Empty => [255; 4],
            Self::Standard => theme.colors.drawer.accent,
            Self::Agent => hyprdeck_core::handoff_visual::ORANGE,
        }
    }
}

#[derive(Default)]
pub struct NotificationWidget {
    history: NotificationHistory,
    inks: [StatusInk; 2],
    history_revision: Option<u64>,
}

impl NotificationWidget {
    fn refresh_ink(&mut self) -> bool {
        // snapshot shares the existing Arc rather than copying cards. Most
        // ticks skip scanning entirely; every new revision can reorder colors.
        let (revision, cards) = self.history.snapshot();
        if self.history_revision == Some(revision) {
            return false;
        }
        self.history_revision = Some(revision);
        // History is receipt-ordered (including same-ID replacements), not
        // timestamp-sorted; multiple receipts can share the same second.
        let ink = cards.first().map_or([StatusInk::Empty; 2], |card| {
            let latest = StatusInk::from_card(card);
            let other = cards
                .iter()
                .skip(1)
                .map(StatusInk::from_card)
                .find(|&ink| ink != latest)
                .unwrap_or(latest);
            [latest, other]
        });
        std::mem::replace(&mut self.inks, ink) != ink
    }
}

impl PanelModule for NotificationWidget {
    fn id(&self) -> &str {
        ID
    }
    fn desired_size(&self, theme: &ThemeContext) -> Size {
        Size::new(theme.icon_slot_size, theme.icon_slot_size)
    }
    fn connect_notification_history(&mut self, history: &NotificationHistory) {
        self.history = history.clone();
        self.history_revision = None;
        self.refresh_ink();
    }
    fn update(&mut self, _: &UpdateContext<'_>) -> bool {
        self.refresh_ink()
    }
    fn render(&self, canvas: &mut Pixmap, theme: &ThemeContext, bounds: Rect) {
        let (glyph, stroke) = status_glyph(bounds, theme);
        let gap = (glyph.width * 0.18).round().max(1.);
        let left = (glyph.center().x - (stroke * 2. + gap) / 2.).round();
        for (x, ink) in [left, left + stroke + gap]
            .into_iter()
            .zip(self.inks.map(|ink| ink.color(theme)))
        {
            draw::fill_rect(
                canvas,
                Rect::new(x, glyph.y, stroke, (glyph.height * 0.66).floor().max(1.)),
                ink,
            );
            draw::fill_rect(
                canvas,
                Rect::new(x, glyph.y + glyph.height - stroke, stroke, stroke),
                ink,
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
        let (revision, cards) = self.history.snapshot();
        Some(Box::new(Drawer {
            history: self.history.clone(),
            revision,
            cards,
            offset: 0.,
            expanded: None,
            clear_hover: false,
            hovered_card: None,
            hovered_corner: false,
            pulse_elapsed: 0.,
            pulse_frame: 0.,
            layout: RefCell::new(ExpandedLayout::default()),
            icons: RefCell::new(HashMap::new()),
        }))
    }
}

#[derive(Default)]
struct ExpandedLayout {
    revision: u64,
    key: Option<u64>,
    width: f32,
    font: String,
    title: Vec<String>,
    body: Vec<String>,
}

impl ExpandedLayout {
    fn text(&self) -> ExpandedText<'_> {
        ExpandedText {
            title: &self.title,
            body: &self.body,
        }
    }
}

type CachedIcons = HashMap<(String, String, String), Option<image::RgbaImage>>;

struct Drawer {
    history: NotificationHistory,
    revision: u64,
    cards: Arc<Vec<HistoryCard>>,
    offset: f32,
    expanded: Option<u64>,
    clear_hover: bool,
    hovered_card: Option<u64>,
    hovered_corner: bool,
    pulse_elapsed: f32,
    pulse_frame: f32,
    icons: RefCell<CachedIcons>,
    layout: RefCell<ExpandedLayout>,
}

impl Drawer {
    fn clear_button(bounds: Rect) -> Rect {
        Rect::new((bounds.width - 114.).max(0.), 7., 104., 38.)
    }
    fn card_width(bounds: Rect) -> f32 {
        (bounds.width - 2. * MARGIN - 5.).max(1.)
    }
    fn visible_height(bounds: Rect) -> f32 {
        (bounds.height - HEADER).max(0.)
    }
    fn height(&self, key: u64) -> f32 {
        let layout = self.layout.borrow();
        if self.expanded == Some(key) && layout.key == Some(key) {
            layout.text().height()
        } else {
            CARD_HEIGHT
        }
    }
    fn max_offset(&self, bounds: Rect) -> f32 {
        let total = 2. * MARGIN
            + self
                .cards
                .iter()
                .map(|c| self.height(c.key) + CARD_GAP)
                .sum::<f32>();
        (total - CARD_GAP - Self::visible_height(bounds)).max(0.)
    }
    fn rows(&self, bounds: Rect) -> impl Iterator<Item = (Rect, &HistoryCard)> {
        let mut y = MARGIN - self.offset.min(self.max_offset(bounds));
        self.cards.iter().map(move |c| {
            let h = self.height(c.key);
            let r = Rect::new(MARGIN, y, Self::card_width(bounds), h);
            y += h + CARD_GAP;
            (r, c)
        })
    }
    fn close_hit(card: Rect, bounds: Rect) -> Option<Rect> {
        let y = card.y.max(0.);
        let bottom = (card.y + card.height).min(Self::visible_height(bounds));
        (bottom > y).then(|| {
            Rect::new(
                card.x + card.width - DISMISS_HIT_WIDTH,
                y,
                DISMISS_HIT_WIDTH + 5.,
                bottom - y,
            )
        })
    }

    fn dismiss_at(&self, bounds: Rect, point: Point) -> Option<u64> {
        self.rows(bounds).find_map(|(card, item)| {
            Self::close_hit(card, bounds)
                .is_some_and(|r| r.contains(point))
                .then_some(item.key)
        })
    }

    fn retarget_hover(&mut self, bounds: Rect, pointer: Point) -> bool {
        let clear = !self.cards.is_empty() && Self::clear_button(bounds).contains(pointer);
        let (card, corner) =
            if !clear && pointer.y >= HEADER && pointer.y < bounds.height && bounds.width >= 150. {
                let point = Point::new(pointer.x, pointer.y - HEADER);
                if let Some(key) = self.dismiss_at(bounds, point) {
                    (Some(key), true)
                } else {
                    (
                        self.rows(bounds)
                            .find(|(r, _)| r.contains(point))
                            .map(|(_, c)| c.key),
                        false,
                    )
                }
            } else {
                (None, false)
            };
        let card_changed = std::mem::replace(&mut self.hovered_card, card) != card;
        let corner_changed = std::mem::replace(&mut self.hovered_corner, corner) != corner;
        let clear_changed = std::mem::replace(&mut self.clear_hover, clear) != clear;
        if clear_changed {
            self.pulse_elapsed = 0.;
            self.pulse_frame = 0.;
        }
        card_changed || corner_changed || clear_changed
    }

    fn draw_close_strip(canvas: &mut Pixmap, hit: Rect, hot: bool) {
        let strip = Rect::new(
            hit.x + 4.,
            hit.y + 2.,
            hit.width - 7.,
            (hit.height - 4.).max(0.),
        );
        draw::fill_rounded_rect(
            canvas,
            strip,
            if hot {
                [168, 39, 56, 230]
            } else {
                [120, 36, 52, 168]
            },
            5.,
        );
        if strip.height < 2. * DISMISS_MARK_RADIUS + 4. {
            return;
        }
        let center = strip.center();
        let d = DISMISS_MARK_RADIUS;
        for direction in [-1., 1.] {
            draw::draw_line(
                canvas,
                Point::new(center.x - d, center.y - direction * d),
                Point::new(center.x + d, center.y + direction * d),
                [255, 238, 241, 255],
                2.,
            );
        }
    }

    fn buttons(r: Rect) -> (Rect, Rect) {
        let x = card_ui::text_left(r);
        let width = ((card_ui::drawer_text_width(r.width) - 8.) / 2.).clamp(0., 124.);
        let y = r.y + r.height - 39.;
        (
            Rect::new(x, y, width, 30.),
            Rect::new(x + width + 8., y, width, 30.),
        )
    }
    fn refresh_layout(&self, bounds: Rect, font: &str) {
        let mut layout = self.layout.borrow_mut();
        let width = card_ui::drawer_text_width(Self::card_width(bounds));
        if layout.key == self.expanded
            && layout.width == width
            && layout.font == font
            && layout.revision == self.revision
        {
            return;
        }
        *layout = ExpandedLayout {
            key: self.expanded,
            revision: self.revision,
            width,
            font: font.to_owned(),
            ..Default::default()
        };
        if let Some(c) = self.cards.iter().find(|c| Some(c.key) == self.expanded) {
            let content = CardContent::from(c);
            layout.title = wrap(content.title(), width, font, TITLE_SIZE);
            layout.body = wrap(content.body, width, font, BODY_SIZE);
        }
    }

    fn render_card(&self, canvas: &mut Pixmap, theme: &ThemeContext, r: Rect, card: &HistoryCard) {
        let content = CardContent::from(card);
        let key = (
            card.desktop_entry.clone(),
            card.app.clone(),
            card.icon.clone(),
        );
        let mut icons = self.icons.borrow_mut();
        if icons.len() >= 64 && !icons.contains_key(&key) {
            icons.clear();
        }
        let icon = icons.entry(key).or_insert_with(|| content.load_icon());
        let layout = self.layout.borrow();
        let expanded = self.expanded == Some(card.key);
        content.render(
            canvas,
            theme,
            r,
            icon.as_ref(),
            expanded.then(|| layout.text()),
            if self.clear_hover {
                Some(CardOverlay::DismissPreview(preview_border(
                    self.pulse_elapsed,
                )))
            } else {
                Some(if self.hovered_card == Some(card.key) {
                    CardOverlay::Hover
                } else {
                    CardOverlay::IdleDrawer
                })
            },
        );
        if expanded {
            let font = &theme.fonts.family;
            let (open, dismiss) = Self::buttons(r);
            let enabled = self.history.can_open(card.key);
            draw::fill_rounded_rect(canvas, dismiss, DISMISS_BUTTON, 5.);
            draw::fill_rounded_rect(
                canvas,
                open,
                if enabled {
                    theme.colors.drawer.selection
                } else {
                    theme.colors.drawer.surface
                },
                5.,
            );
            draw::draw_text_centered(canvas, "×  Dismiss", dismiss, font, 13., DISMISS_INK);
            draw::draw_text_centered(
                canvas,
                "Open",
                open,
                font,
                13.,
                if enabled {
                    theme.colors.drawer.accent
                } else {
                    theme.colors.drawer.muted
                },
            );
        }
    }
}

impl PopupContent for Drawer {
    fn desired_size(&self, _: &ThemeContext) -> Size {
        Size::new(412., 576.)
    }
    fn presentation_scale(&self) -> f32 {
        1.
    }
    fn render(&self, canvas: &mut Pixmap, theme: &ThemeContext, bounds: Rect) {
        canvas.fill(tiny_skia::Color::TRANSPARENT);
        draw::fill_rounded_rect(
            canvas,
            bounds,
            crate::render_utils::dim_color(theme.colors.drawer.background, 235. / 255.),
            0.,
        );
        let font = &theme.fonts.family;
        let clear = Self::clear_button(bounds);
        let title_width = (clear.x - 69.).clamp(1., 188.);
        let title = "Notifications";
        draw::draw_text_ellipsis(
            canvas,
            title,
            Rect::new(16., 8., title_width, 36.),
            font,
            22.,
            theme.colors.drawer.foreground,
        );
        let count_x = 16. + draw::measure_text_line(title, font, 22.).min(title_width) + 14.;
        draw::draw_text(
            canvas,
            &self.cards.len().to_string(),
            Rect::new(count_x, 8., 52., 36.),
            font,
            22.,
            theme.colors.drawer.accent,
        );
        if !self.cards.is_empty() {
            draw::fill_rounded_rect(
                canvas,
                clear,
                if self.clear_hover {
                    DISMISS_BUTTON
                } else {
                    theme.colors.drawer.surface
                },
                6.,
            );
        }
        draw::draw_text_centered(
            canvas,
            "×  Clear All",
            clear,
            font,
            14.,
            if self.cards.is_empty() {
                theme.colors.drawer.muted
            } else {
                DISMISS_INK
            },
        );
        if bounds.width < 150. || Self::visible_height(bounds) <= 0. {
            return;
        }
        self.refresh_layout(bounds, font);
        let scale = hyprdeck_core::popup::raster_scale();
        let header_px = (HEADER * scale).round() as u32;
        let Some(mut list) = Pixmap::new(canvas.width(), canvas.height().saturating_sub(header_px))
        else {
            return;
        };
        if self.cards.is_empty() {
            draw::draw_text_centered(
                &mut list,
                "No notifications",
                Rect::new(0., 20., bounds.width, 28.),
                font,
                16.,
                theme.colors.drawer.muted,
            );
        }
        for (r, card) in self.rows(bounds) {
            if r.y < Self::visible_height(bounds) && r.y + r.height > 0. {
                self.render_card(&mut list, theme, r, card);
            }
        }
        // Paint the mark inside the hovered card's existing hit strip.
        if !self.clear_hover
            && let Some(key) = self.hovered_card
            && let Some((r, _)) = self.rows(bounds).find(|(_, card)| card.key == key)
            && let Some(hit) = Self::close_hit(r, bounds)
        {
            Self::draw_close_strip(&mut list, hit, self.hovered_corner);
        }
        let max = self.max_offset(bounds);
        if max > 0. {
            let h = Self::visible_height(bounds);
            let thumb = (h * h / (max + h)).clamp(1., h);
            draw::fill_rounded_rect(
                &mut list,
                Rect::new(
                    bounds.width - 6.,
                    (h - thumb) * (self.offset / max).min(1.),
                    3.,
                    thumb,
                ),
                crate::render_utils::dim_color(theme.colors.drawer.separator, 210. / 255.),
                1.5,
            );
        }
        canvas.draw_pixmap(
            0,
            header_px as i32,
            list.as_ref(),
            &tiny_skia::PixmapPaint::default(),
            tiny_skia::Transform::identity(),
            None,
        );
    }

    fn handle_event(&mut self, event: &InputEvent, bounds: Rect) -> PopupEventResult {
        match *event {
            InputEvent::MousePress {
                x,
                y,
                button: MouseButton::Left,
            } => {
                if Self::clear_button(bounds).contains(Point::new(x, y)) {
                    self.history
                        .dismiss_many(self.cards.iter().map(|card| card.key));
                    self.clear_hover = false;
                    self.expanded = None;
                    self.offset = 0.;
                    self.update();
                    return PopupEventResult::Handled;
                }
                if y < HEADER || bounds.width < 150. {
                    return PopupEventResult::Ignored;
                }
                let point = Point::new(x, y - HEADER);
                if !self.clear_hover
                    && let Some(key) = self.dismiss_at(bounds, point)
                {
                    self.history.dismiss(key);
                    self.update();
                    self.retarget_hover(bounds, Point::new(x, y));
                    return PopupEventResult::Handled;
                }
                let Some((r, key)) = self
                    .rows(bounds)
                    .find(|(r, _)| r.contains(point))
                    .map(|(r, c)| (r, c.key))
                else {
                    return PopupEventResult::Ignored;
                };
                if self.expanded == Some(key) {
                    let (open, dismiss) = Self::buttons(r);
                    if dismiss.contains(point) {
                        self.history.dismiss(key);
                        self.expanded = None;
                        self.update();
                        self.retarget_hover(bounds, Point::new(x, y));
                        return PopupEventResult::Handled;
                    }
                    if open.contains(point) {
                        return if self.history.can_open(key) {
                            PopupEventResult::OpenNotification(key)
                        } else {
                            PopupEventResult::Handled
                        };
                    }
                    self.expanded = None;
                } else {
                    // Keep the newly expanded card in view, including on small outputs.
                    self.offset = (MARGIN
                        + self
                            .cards
                            .iter()
                            .take_while(|c| c.key != key)
                            .map(|_| CARD_HEIGHT + CARD_GAP)
                            .sum::<f32>()
                        - MARGIN)
                        .max(0.);
                    self.expanded = Some(key);
                }
                PopupEventResult::Handled
            }
            InputEvent::MouseMove { x, y } => {
                if self.retarget_hover(bounds, Point::new(x, y)) {
                    PopupEventResult::Handled
                } else {
                    PopupEventResult::Ignored
                }
            }
            InputEvent::Scroll { dy, .. } if dy.is_finite() && dy != 0. => {
                self.hovered_card = None;
                self.hovered_corner = false;
                self.offset = (self.offset + dy.signum() * 48.).clamp(0., self.max_offset(bounds));
                PopupEventResult::Handled
            }
            InputEvent::KeyPress {
                key: 0xff55 | 0xff56 | 0xff52 | 0xff54,
                ..
            } => {
                let InputEvent::KeyPress { key, .. } = *event else {
                    unreachable!()
                };
                let page = Self::visible_height(bounds) - 20.;
                let step = match key {
                    0xff55 => -page,
                    0xff56 => page,
                    0xff52 => -48.,
                    _ => 48.,
                };
                self.hovered_card = None;
                self.hovered_corner = false;
                self.offset = (self.offset + step).clamp(0., self.max_offset(bounds));
                PopupEventResult::Handled
            }
            _ => PopupEventResult::Ignored,
        }
    }

    fn is_animating(&self) -> bool {
        self.clear_hover
            && self.pulse_elapsed < PULSE_DURATION
            && std::env::var_os("HYPRDECK_REDUCED_MOTION").is_none()
    }

    fn tick_animation(&mut self, dt: f32) -> bool {
        if !self.is_animating() {
            return false;
        }
        self.pulse_elapsed = (self.pulse_elapsed + dt.max(0.)).min(PULSE_DURATION);
        self.pulse_frame += dt.max(0.);
        if self.pulse_elapsed >= PULSE_DURATION || self.pulse_frame >= PULSE_FRAME_SECONDS {
            self.pulse_frame %= PULSE_FRAME_SECONDS;
            true
        } else {
            false
        }
    }

    fn pointer_left(&mut self) -> bool {
        std::mem::take(&mut self.clear_hover)
            | std::mem::take(&mut self.hovered_corner)
            | self.hovered_card.take().is_some()
    }

    fn update(&mut self) -> bool {
        let (revision, cards) = self.history.snapshot();
        if self.revision == revision {
            return false;
        }
        self.revision = revision;
        self.cards = cards;
        if self.cards.is_empty() {
            self.clear_hover = false;
        }
        if !self.cards.iter().any(|c| Some(c.key) == self.hovered_card) {
            self.hovered_card = None;
            self.hovered_corner = false;
        }
        if !self.cards.iter().any(|c| Some(c.key) == self.expanded) {
            self.expanded = None;
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn drawer(text: &str) -> Drawer {
        let history = NotificationHistory::restore(vec![HistoryCard {
            key: 1,
            app: "Fixture".into(),
            icon: String::new(),
            desktop_entry: String::new(),
            received_unix: None,
            summary: "Notification detail".into(),
            body: text.into(),
            agent_reload: false,
        }]);
        let mut widget = NotificationWidget::default();
        widget.connect_notification_history(&history);
        let (revision, cards) = history.snapshot();
        Drawer {
            history,
            revision,
            cards,
            offset: 0.,
            expanded: None,
            clear_hover: false,
            hovered_card: None,
            hovered_corner: false,
            pulse_elapsed: 0.,
            pulse_frame: 0.,
            icons: RefCell::default(),
            layout: RefCell::default(),
        }
    }

    fn click(drawer: &mut Drawer, bounds: Rect, x: f32, y: f32) -> PopupEventResult {
        drawer.handle_event(
            &InputEvent::MousePress {
                x,
                y,
                button: MouseButton::Left,
            },
            bounds,
        )
    }

    #[test]
    fn status_glyphs_share_height_and_show_history_colors_without_a_badge() {
        use hyprdeck_core::{ColorPalette, FontConfig, Padding, ResolvedModuleStyles};

        let mut widget = NotificationWidget::default();
        let theme = ThemeContext {
            colors: ColorPalette {
                drawer: Default::default(),
                background: [0; 4],
                foreground: [238, 238, 236, 255],
                accent: [255, 0, 0, 255],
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
            icon_slot_size: 30.,
            icon_padding: 3.,
            verbose_text_padding: 3.,
            module_styles: ResolvedModuleStyles::default(),
        };
        let raster = |widget: &NotificationWidget| {
            let mut pixmap = Pixmap::new(30, 30).unwrap();
            widget.render(&mut pixmap, &theme, Rect::new(0., 0., 30., 30.));
            pixmap
        };
        let color_at = |pixmap: &Pixmap, x, y| {
            let p = pixmap.pixel(x, y).unwrap();
            [p.red(), p.green(), p.blue(), p.alpha()]
        };
        let empty = raster(&widget);
        let mut hamburger = Pixmap::new(30, 30).unwrap();
        crate::quick_controls::QuickControls::new(Default::default()).render(
            &mut hamburger,
            &theme,
            Rect::new(0., 0., 30., 30.),
        );
        let ink_rows = |canvas: &Pixmap, x| {
            (0..canvas.height())
                .filter(|&y| color_at(canvas, x, y)[3] >= 128)
                .collect::<Vec<_>>()
        };
        let (glyph, stroke) =
            crate::quick_controls::status_glyph(Rect::new(0., 0., 30., 30.), &theme);
        let gap = (glyph.width * 0.18).round().max(1.);
        let left = (glyph.center().x - (stroke * 2. + gap) / 2.).round() as u32;
        let right = left + (stroke + gap) as u32;
        let mark_rows = ink_rows(&empty, left);
        let menu_rows = ink_rows(&hamburger, 15);
        assert_eq!(mark_rows, ink_rows(&empty, right));
        assert!(
            ink_rows(&empty, left + stroke as u32).is_empty(),
            "gap must stay dark"
        );
        assert_eq!(mark_rows.first(), menu_rows.first());
        assert_eq!(mark_rows.last(), menu_rows.last());
        assert_eq!(menu_rows.len(), 3 * stroke as usize);
        assert_eq!(menu_rows.windows(2).filter(|p| p[1] > p[0] + 1).count(), 2);
        let dot_y = (glyph.y + glyph.height - stroke / 2.).floor() as u32;
        let outer = glyph.y as u32;
        assert_eq!(
            color_at(&hamburger, glyph.x as u32, outer),
            theme.colors.foreground
        );
        for x in [left, right] {
            assert_eq!(color_at(&empty, x, outer), [255; 4]);
            assert_eq!(color_at(&empty, x, dot_y), [255; 4]);
        }
        let mut cube = Pixmap::new(30, 30).unwrap();
        draw::draw_menu_icon(
            &mut cube,
            draw::icon_content_rect(Rect::new(0., 0., 30., 30.), theme.icon_padding),
            [255; 4],
        );
        let cube_rows = ink_rows(&cube, 15);
        assert_eq!(mark_rows.first(), cube_rows.first());
        assert_eq!(mark_rows.last(), cube_rows.last());
        use hyprdeck_core::notification::{NotificationCenter, NotificationRequest};
        let mut center = NotificationCenter::with_history(widget.history.clone());
        let now = std::time::Instant::now();
        let config = Default::default();
        let ordinary = |center: &mut NotificationCenter, summary: &str| {
            center.notify(
                NotificationRequest {
                    id: 31,
                    app_name: "Notification QA".into(),
                    app_icon: String::new(),
                    desktop_entry: String::new(),
                    open_target: None,
                    summary: summary.into(),
                    body: String::new(),
                    actions: vec![],
                    expire_timeout_ms: 0,
                },
                &config,
                now,
            )
        };
        let state = |widget: &NotificationWidget, left_ink, right_ink| {
            let im = raster(widget);
            assert_eq!(ink_rows(&im, left), mark_rows);
            assert_eq!(ink_rows(&im, right), mark_rows);
            assert!(ink_rows(&im, left + stroke as u32).is_empty());
            assert_eq!(
                im.pixels().iter().map(|p| p.alpha()).collect::<Vec<_>>(),
                empty.pixels().iter().map(|p| p.alpha()).collect::<Vec<_>>(),
                "history never adds a badge or alters the glyph shape"
            );
            for y in [outer, dot_y] {
                assert_eq!(color_at(&im, left, y), left_ink);
                assert_eq!(color_at(&im, right, y), right_ink);
            }
        };
        let cyan = theme.colors.drawer.accent;
        let orange = hyprdeck_core::handoff_visual::ORANGE;
        assert!(!widget.is_animating());
        ordinary(&mut center, "Standard");
        assert!(widget.refresh_ink());
        state(&widget, cyan, cyan);
        center.notify_agent_reload(["Local reload".into()], now);
        let (_, history) = widget.history.snapshot();
        assert_eq!(history.len(), 2);
        assert!(widget.refresh_ink());
        state(&widget, orange, cyan);
        ordinary(&mut center, "Replacement");
        assert_eq!(widget.history.snapshot().1.len(), 2);
        assert!(
            widget.refresh_ink(),
            "same-count replacement changes newest color"
        );
        state(&widget, cyan, orange);
        assert!(!widget.refresh_ink());
        let (_, history) = widget.history.snapshot();
        assert!(widget.history.dismiss(history[0].key));
        assert!(widget.refresh_ink());
        state(&widget, orange, orange);
        assert!(widget.history.dismiss(history[1].key));
        assert!(widget.refresh_ink());
        state(&widget, [255; 4], [255; 4]);
    }

    #[test]
    fn border_pulse_is_slow_and_remains_visible() {
        assert_eq!(preview_border(0.)[3], 255);
        assert_eq!(preview_border(PULSE_SECONDS / 2.)[3], 155);
        assert_eq!(preview_border(PULSE_SECONDS)[3], 255);
        let mut d = drawer("sample");
        d.clear_hover = true;
        if d.is_animating() {
            assert!(!d.tick_animation(PULSE_FRAME_SECONDS / 2.));
            assert!(d.tick_animation(PULSE_FRAME_SECONDS));
            assert!(d.tick_animation(PULSE_DURATION));
            assert!(!d.is_animating());
        }
    }

    #[test]
    fn clear_all_previews_then_keeps_drawer_open_and_empty() {
        let mut d = drawer("sample");
        let b = Rect::new(0., 0., 412., 400.);
        let target = Drawer::clear_button(b).center();
        let motion = InputEvent::MouseMove {
            x: target.x,
            y: target.y,
        };
        assert!(matches!(
            d.handle_event(&motion, b),
            PopupEventResult::Handled
        ));
        assert!(d.clear_hover);
        assert_eq!(d.cards.len(), 1);
        assert!(d.pointer_left());
        assert!(!d.clear_hover);
        assert!(matches!(
            click(&mut d, b, target.x, target.y),
            PopupEventResult::Handled
        ));
        assert!(d.cards.is_empty());
        assert!(d.history.snapshot().1.is_empty());
    }

    #[test]
    fn broad_dismiss_retargets_after_reflow_without_pointer_motion() {
        let mut d = drawer("Fixture");
        let mut cards = (*d.cards).clone();
        for key in [2, 3] {
            let mut card = cards[0].clone();
            card.key = key;
            cards.push(card);
        }
        d.history = NotificationHistory::restore(cards);
        (d.revision, d.cards) = d.history.snapshot();
        let bounds = Rect::new(0., 0., 412., 400.);
        let row = d.rows(bounds).next().unwrap().0;
        let x = row.x + row.width - 20.;
        let y = HEADER + row.y + row.height - 6.;
        assert!(d.retarget_hover(bounds, Point::new(x, y)));
        for key in 1..=3 {
            assert_eq!(d.hovered_card, Some(key));
            assert!(d.hovered_corner);
            assert!(matches!(
                click(&mut d, bounds, x, y),
                PopupEventResult::Handled
            ));
        }
        assert!(d.cards.is_empty());
        assert_eq!(d.hovered_card, None);
    }

    #[test]
    fn expanded_text_wraps_and_long_cards_scroll() {
        let token = "λ".repeat(170);
        let wrapped = wrap(&format!("row one\n\n{token}"), 100., "sans-serif", 13.);
        assert_eq!(&wrapped[..2], &["row one", ""]);
        assert_eq!(wrapped[2..].concat(), token);
        let mut d = drawer(&"A line of detail.\n".repeat(60));
        let b = Rect::new(0., 0., 412., 400.);
        assert!(matches!(
            click(&mut d, b, 128., 80.),
            PopupEventResult::Handled
        ));
        d.refresh_layout(b, "sans-serif");
        assert!(d.height(1) > b.height && d.max_offset(b) > b.height);
        assert_eq!(d.layout.borrow().body.len(), 60);
        d.offset = d.max_offset(b);
        let row = d.rows(b).next().unwrap().0;
        let (open, dismiss) = Drawer::buttons(row);
        assert!(open.y + HEADER < b.height);
        assert!(matches!(
            click(&mut d, b, open.x + 1., open.y + HEADER + 1.),
            PopupEventResult::Handled
        ));
        assert_eq!(d.cards.len(), 1);
        assert!(matches!(
            click(&mut d, b, dismiss.x + 1., dismiss.y + HEADER + 1.),
            PopupEventResult::Handled
        ));
        assert!(d.cards.is_empty());
    }
}

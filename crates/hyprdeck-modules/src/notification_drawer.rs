//! Right-edge notification history with an independent toast lifecycle.
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;

use hyprdeck_core::notification_history::{HistoryCard, NotificationHistory};
use hyprdeck_core::{
    EventResult, InputEvent, ModuleConfigSchema, MouseButton, PanelModule, Pixmap, Point,
    PopupContent, PopupEventResult, Rect, Size, ThemeContext, UpdateContext,
};

use crate::{icon_utils, render_utils as draw};

pub const ID: &str = "notification_history";
const HEADER: f32 = 76.0;
const CARD_HEIGHT: f32 = 88.0;
const CARD_GAP: f32 = 8.0;
const MARGIN: f32 = 12.0;
const TEXT: [u8; 4] = [229, 239, 255, 255];
const MUTED: [u8; 4] = [156, 176, 205, 255];
const CYAN: [u8; 4] = [106, 222, 250, 255];

#[derive(Default)]
pub struct NotificationWidget {
    history: NotificationHistory,
    count: usize,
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
        self.count = history.snapshot().1.len();
    }
    fn update(&mut self, _: &UpdateContext<'_>) -> bool {
        let count = self.history.snapshot().1.len();
        let dirty = count != self.count;
        self.count = count;
        dirty
    }
    fn render(&self, canvas: &mut Pixmap, theme: &ThemeContext, bounds: Rect) {
        let r = draw::icon_content_rect(bounds, theme.icon_padding);
        let x = r.center().x;
        let y = r.center().y;
        let k = (r.width.min(r.height) / 20.).max(0.1);
        let ink = theme.colors.foreground;
        draw::fill_rounded_rect(
            canvas,
            Rect::new(x - 5. * k, y - 7. * k, 10. * k, 12. * k),
            ink,
            3. * k,
        );
        draw::fill_rounded_rect(
            canvas,
            Rect::new(x - 7. * k, y + 3. * k, 14. * k, 2. * k),
            ink,
            k,
        );
        draw::fill_rounded_rect(canvas, Rect::new(x - k, y + 6. * k, 2. * k, 2. * k), ink, k);
        if self.count != 0 {
            draw::fill_rounded_rect(
                canvas,
                Rect::new(x + 4. * k, y - 8. * k, 5. * k, 5. * k),
                theme.colors.accent,
                2.5 * k,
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
            offset: 0,
            icons: RefCell::new(HashMap::new()),
        }))
    }
}

struct Drawer {
    history: NotificationHistory,
    revision: u64,
    cards: Arc<Vec<HistoryCard>>,
    offset: usize,
    icons: RefCell<HashMap<String, Option<image::RgbaImage>>>,
}

impl Drawer {
    fn slots(bounds: Rect) -> usize {
        ((bounds.height - HEADER - MARGIN + CARD_GAP) / (CARD_HEIGHT + CARD_GAP)).max(0.) as usize
    }

    fn card(bounds: Rect, index: usize) -> Rect {
        Rect::new(
            MARGIN,
            HEADER + index as f32 * (CARD_HEIGHT + CARD_GAP),
            (bounds.width - 2. * MARGIN).max(0.),
            CARD_HEIGHT,
        )
    }

    fn close(bounds: Rect) -> Rect {
        Rect::new(bounds.width - 48., MARGIN, 36., 34.)
    }

    fn dismiss(bounds: Rect, index: usize) -> Rect {
        let card = Self::card(bounds, index);
        Rect::new(card.x + card.width - 36., card.y + 8., 30., 30.)
    }

    fn scroll(&mut self, amount: i32, bounds: Rect) {
        self.offset = self
            .offset
            .saturating_add_signed(amount as isize)
            .min(self.cards.len().saturating_sub(Self::slots(bounds).max(1)));
    }

    fn render_card(
        &self,
        canvas: &mut Pixmap,
        theme: &ThemeContext,
        bounds: Rect,
        slot: usize,
        card: &HistoryCard,
    ) {
        let r = Self::card(bounds, slot);
        let cue = if card.agent_reload {
            hyprdeck_core::handoff_visual::ORANGE
        } else {
            CYAN
        };
        draw::fill_rounded_rect(canvas, r, [29, 42, 66, 225], 9.);
        if card.agent_reload {
            draw::fill_rounded_rect(
                canvas,
                Rect::new(r.x, r.y + 6., 3., r.height - 12.),
                cue,
                1.5,
            );
        }
        let icon_r = Rect::new(r.x + 12., r.y + 12., 38., 38.);
        draw::fill_rounded_rect(canvas, icon_r, [18, 29, 50, 250], 6.);
        let mut icons = self.icons.borrow_mut();
        if icons.len() >= 64 && !icons.contains_key(&card.icon) {
            icons.clear();
        }
        if let Some(icon) = icons
            .entry(card.icon.clone())
            .or_insert_with(|| icon_utils::load_notification_icon(&card.icon))
        {
            draw::draw_image(canvas, icon, icon_r.inset(4., 4., 4., 4.), 1.);
        } else {
            let initial = card
                .app
                .chars()
                .find(|c| c.is_alphanumeric())
                .unwrap_or('?');
            draw::draw_text_centered(
                canvas,
                &initial.to_uppercase().to_string(),
                icon_r,
                &theme.fonts.family,
                16.,
                cue,
            );
        }
        let x = r.x + 61.;
        let w = (r.width - 105.).max(1.);
        let font = &theme.fonts.family;
        let app = if card.app.trim().is_empty() {
            "Application"
        } else {
            &card.app
        };
        draw::draw_text_ellipsis(
            canvas,
            &app.replace('\n', " "),
            Rect::new(x, r.y + 8., w, 17.),
            font,
            12.,
            cue,
        );
        draw::draw_text_ellipsis(
            canvas,
            &card.summary.replace('\n', " "),
            Rect::new(x, r.y + 26., w, 21.),
            font,
            16.,
            TEXT,
        );
        let (max_lines, first_line, line_height, font_size) = if card.agent_reload {
            (3, 48., 13., 11.)
        } else {
            (2, 51., 16., 12.)
        };
        for (index, line) in card.body.lines().take(max_lines).enumerate() {
            draw::draw_text_ellipsis(
                canvas,
                line,
                Rect::new(
                    x,
                    r.y + first_line + index as f32 * line_height,
                    w,
                    line_height,
                ),
                font,
                font_size,
                MUTED,
            );
        }
        draw::draw_text_centered(canvas, "×", Self::dismiss(bounds, slot), font, 20., MUTED);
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
        draw::fill_rounded_rect(canvas, bounds, [11, 21, 43, 235], 12.);
        let font = &theme.fonts.family;
        draw::draw_text_ellipsis(
            canvas,
            "Notifications",
            Rect::new(16., 13., (bounds.width - 68.).max(1.), 32.),
            font,
            23.,
            TEXT,
        );
        draw::draw_text(
            canvas,
            &format!("{} saved", self.cards.len()),
            Rect::new(17., 46., 172., 19.),
            font,
            13.,
            MUTED,
        );
        draw::draw_text_centered(canvas, "×", Self::close(bounds), font, 23., CYAN);
        let slots = Self::slots(bounds);
        let first = self
            .offset
            .min(self.cards.len().saturating_sub(slots.max(1)));
        if self.cards.is_empty() && bounds.height >= HEADER + 42. {
            draw::draw_text_centered(
                canvas,
                "No notifications",
                Rect::new(0., HEADER + 20., bounds.width, 28.),
                font,
                16.,
                MUTED,
            );
        }
        for (slot, card) in self.cards.iter().skip(first).take(slots).enumerate() {
            if bounds.width >= 110. {
                self.render_card(canvas, theme, bounds, slot, card);
            }
        }
        if self.cards.len() > slots && slots != 0 {
            let available = bounds.height - HEADER - MARGIN;
            let h = (available * slots as f32 / self.cards.len() as f32).max(16.);
            let progress = first as f32 / (self.cards.len() - slots) as f32;
            draw::fill_rounded_rect(
                canvas,
                Rect::new(
                    bounds.width - 6.,
                    HEADER + (available - h) * progress,
                    3.,
                    h,
                ),
                [87, 143, 172, 210],
                1.5,
            );
        }
    }

    fn handle_event(&mut self, event: &InputEvent, bounds: Rect) -> PopupEventResult {
        match *event {
            InputEvent::MousePress {
                x,
                y,
                button: MouseButton::Left,
            } => {
                let point = Point::new(x, y);
                if Self::close(bounds).contains(point) {
                    return PopupEventResult::Close;
                }
                let slots = Self::slots(bounds);
                let first = self
                    .offset
                    .min(self.cards.len().saturating_sub(slots.max(1)));
                for (slot, card) in self.cards.iter().skip(first).take(slots).enumerate() {
                    if bounds.width >= 110. && Self::dismiss(bounds, slot).contains(point) {
                        self.history.dismiss(card.key);
                        self.update();
                        return PopupEventResult::Handled;
                    }
                }
                PopupEventResult::Ignored
            }
            InputEvent::Scroll { dy, .. } if dy.is_finite() && dy != 0. => {
                self.scroll(if dy > 0. { 1 } else { -1 }, bounds);
                PopupEventResult::Handled
            }
            InputEvent::KeyPress {
                key: 0xff55 | 0xff56 | 0xff52 | 0xff54,
                ..
            } => {
                let InputEvent::KeyPress { key, .. } = *event else {
                    unreachable!()
                };
                let step = Self::slots(bounds).max(1) as i32;
                self.scroll(
                    match key {
                        0xff55 => -step,
                        0xff56 => step,
                        0xff52 => -1,
                        _ => 1,
                    },
                    bounds,
                );
                PopupEventResult::Handled
            }
            _ => PopupEventResult::Ignored,
        }
    }

    fn update(&mut self) -> bool {
        let (revision, cards) = self.history.snapshot();
        if self.revision == revision {
            return false;
        }
        self.revision = revision;
        self.cards = cards;
        true
    }
}

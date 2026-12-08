//! One time-details sidebar built from the three live bar modules and Sol.

use std::cell::{Cell, RefCell};

use hyprdeck_core::{
    EventResult, InputEvent, ModuleConfigSchema, PanelModule, Pixmap, Point, PopupContent,
    PopupEventResult, Rect, Size, ThemeContext, UpdateContext,
};

use crate::render_utils as draw;

pub const ID: &str = "time_details";
const MODULE_IDS: [&str; 3] = ["clock", "calendar", "lunar"];
const CALENDAR: usize = 1;
const BG: [u8; 4] = [11, 21, 43, 235];
const CARD: [u8; 4] = [29, 42, 66, 235];
const TEXT: [u8; 4] = [229, 239, 255, 255];
const HEADER: f32 = 52.;
const MARGIN: f32 = 12.;
const INSET: f32 = 6.;
const GAP: f32 = 8.;

pub fn is_trigger(id: &str) -> bool {
    MODULE_IDS.contains(&id)
}

/// Leaves individual bar widgets and their configurations untouched. Only grouped
/// popup creation is overridden, collecting the real sibling modules' content.
pub(crate) struct TimeTrigger(Box<dyn PanelModule>);

impl TimeTrigger {
    pub fn new(module: Box<dyn PanelModule>) -> Self {
        Self(module)
    }
}

impl PanelModule for TimeTrigger {
    fn id(&self) -> &str {
        self.0.id()
    }

    fn desired_size(&self, theme: &ThemeContext) -> Size {
        self.0.desired_size(theme)
    }

    fn update(&mut self, ctx: &UpdateContext<'_>) -> bool {
        self.0.update(ctx)
    }

    fn render(&self, canvas: &mut Pixmap, theme: &ThemeContext, bounds: Rect) {
        self.0.render(canvas, theme, bounds);
    }

    fn handle_event(&mut self, event: &InputEvent, bounds: Rect) -> EventResult {
        self.0.handle_event(event, bounds)
    }

    fn config_schema(&self) -> ModuleConfigSchema {
        self.0.config_schema()
    }

    fn has_popup(&self) -> bool {
        self.0.has_popup()
    }

    fn popup_content(&self) -> Option<Box<dyn PopupContent>> {
        self.0.popup_content()
    }

    fn anchors_center_group(&self) -> bool {
        self.id() == "clock"
    }

    fn popup_group(&self) -> Option<&str> {
        Some(ID)
    }

    fn supplementary_popup_content(&self, id: &str) -> Option<Box<dyn PopupContent>> {
        self.0.supplementary_popup_content(id)
    }

    fn grouped_popup_content(
        &self,
        modules: &[Box<dyn PanelModule>],
    ) -> Option<Box<dyn PopupContent>> {
        let find = |id| {
            modules
                .iter()
                .find(|module| module.id() == id && module.popup_group() == Some(ID))
        };
        let content = |id| find(id)?.popup_content();
        let (Some(clock), Some(calendar), Some(luna)) =
            (content("clock"), content("calendar"), find("lunar"))
        else {
            return self.0.popup_content();
        };
        let Some(moon) = luna.popup_content() else {
            return self.0.popup_content();
        };
        let mut children = vec![clock, calendar, moon];
        children.extend(luna.supplementary_popup_content("sol"));
        Some(Box::new(TimeDetails::new(children)))
    }
}

#[derive(Clone, Copy)]
struct Section {
    card: Rect,
    body: Rect,
}

struct TimeDetails {
    children: Vec<Box<dyn PopupContent>>,
    scroll: Cell<f32>,
    scroll_limit: Cell<f32>,
    sections: RefCell<Vec<Section>>,
    focused_card: Option<usize>,
    reveal_calendar_from: Cell<Option<f32>>,
}

impl TimeDetails {
    fn new(children: Vec<Box<dyn PopupContent>>) -> Self {
        Self {
            children,
            scroll: Cell::new(0.),
            scroll_limit: Cell::new(0.),
            sections: RefCell::new(Vec::new()),
            focused_card: None,
            reveal_calendar_from: Cell::new(None),
        }
    }

    fn layout(&self, theme: &ThemeContext, width: f32, viewport: f32) -> Vec<Section> {
        let mut y = MARGIN;
        let mut sections: Vec<Section> = self
            .children
            .iter()
            .map(|child| {
                let content = child.desired_size(theme);
                let card = Rect::new(
                    MARGIN,
                    y,
                    (width - 2. * MARGIN).max(0.),
                    INSET + content.height + INSET,
                );
                let body = Rect::new(
                    card.x + INSET,
                    card.y + INSET,
                    (card.width - 2. * INSET).max(0.),
                    content.height,
                );
                y += card.height + GAP;
                Section { card, body }
            })
            .collect();
        let limit = (y - GAP + MARGIN - viewport).max(0.);
        self.scroll_limit.set(limit);
        let mut offset = self.scroll.get().min(limit);
        if let Some(prior_height) = self.reveal_calendar_from.take()
            && let Some(section) = sections.get(CALENDAR)
            && section.body.height > prior_height
            && section.card.height <= viewport
        {
            // Reveal the details on shorter screens without jumping when
            // the card is already fully visible or taller than the viewport.
            offset = offset
                .clamp(
                    (section.card.y + section.card.height - viewport).max(0.),
                    section.card.y,
                )
                .min(limit);
        }
        self.scroll.set(offset);
        for section in &mut sections {
            section.card.y -= offset;
            section.body.y -= offset;
        }
        sections
    }

    fn scroll_by(&mut self, dy: f32) -> PopupEventResult {
        let old_scroll = self.scroll.get();
        let next_scroll = (old_scroll + dy).clamp(0., self.scroll_limit.get());
        self.scroll.set(next_scroll);
        if (old_scroll - next_scroll).abs() > f32::EPSILON {
            PopupEventResult::Handled
        } else {
            PopupEventResult::Ignored
        }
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

impl PopupContent for TimeDetails {
    fn desired_size(&self, _: &ThemeContext) -> Size {
        Size::new(412., 680.)
    }

    fn presentation_scale(&self) -> f32 {
        1.
    }

    fn render(&self, canvas: &mut Pixmap, theme: &ThemeContext, bounds: Rect) {
        canvas.fill(tiny_skia::Color::TRANSPARENT);
        draw::fill_rect(canvas, bounds, BG);
        draw::draw_text(
            canvas,
            "Time Details",
            Rect::new(16., 8., (bounds.width - 32.).max(1.), 36.),
            &theme.fonts.family,
            22.,
            TEXT,
        );
        let viewport = (bounds.height - HEADER).max(0.);
        let scale = hyprdeck_core::popup::raster_scale();
        let top = (HEADER * scale).round() as u32;
        let Some(mut list) = Pixmap::new(canvas.width(), canvas.height().saturating_sub(top))
        else {
            return;
        };
        let sections = self.layout(theme, bounds.width, viewport);
        for (i, section) in sections.iter().enumerate() {
            let Section { card, body } = *section;
            if card.y + card.height <= 0. || card.y >= viewport {
                continue;
            }
            draw::fill_rounded_rect(&mut list, card, CARD, 8.);
            // Render nested popups in their own canvas: preserve clipping and
            // output density without retaining a duplicate module instance.
            if body.y + body.height > 0.
                && body.y < viewport
                && let Some(mut child) = Pixmap::new(
                    (body.width * scale).ceil() as u32,
                    (body.height * scale).ceil() as u32,
                )
            {
                self.children[i].render(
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
        let limit = self.scroll_limit.get();
        if limit > 0. && viewport > 0. {
            let thumb = (viewport * viewport / (viewport + limit))
                .max(10.)
                .min(viewport);
            let y = (viewport - thumb) * (self.scroll.get() / limit).clamp(0., 1.);
            draw::fill_rounded_rect(
                &mut list,
                Rect::new(bounds.width - 6., y, 3., thumb),
                [87, 143, 172, 210],
                1.5,
            );
        }
        self.sections.replace(sections);
        blit(canvas, &list, 0, top as i32);
    }

    fn handle_event(&mut self, event: &InputEvent, bounds: Rect) -> PopupEventResult {
        match *event {
            InputEvent::Scroll { dy, .. } if dy.is_finite() && dy != 0. => {
                if let Some(i) = self.focused_card
                    && let Some(section) = self.sections.borrow().get(i).copied()
                {
                    let body = section.body;
                    let result = self.children[i]
                        .handle_event(event, Rect::new(0., 0., body.width, body.height));
                    if !matches!(result, PopupEventResult::Ignored) {
                        return result;
                    }
                }
                self.scroll_by(dy.signum() * 48.)
            }
            InputEvent::KeyPress { key, .. } => {
                if let Some(i) = self.focused_card
                    && let Some(section) = self.sections.borrow().get(i).copied()
                {
                    let body = section.body;
                    let result = self.children[i]
                        .handle_event(event, Rect::new(0., 0., body.width, body.height));
                    if !matches!(result, PopupEventResult::Ignored) {
                        self.reveal_calendar_from
                            .set((i == CALENDAR).then_some(body.height));
                        return result;
                    }
                }
                match key {
                    0xff52 => self.scroll_by(-48.),                              // Up
                    0xff54 => self.scroll_by(48.),                               // Down
                    0xff55 => self.scroll_by(-(bounds.height - HEADER).max(1.)), // Page Up
                    0xff56 => self.scroll_by((bounds.height - HEADER).max(1.)),  // Page Down
                    _ => PopupEventResult::Ignored,
                }
            }
            InputEvent::MousePress { x, y, .. }
            | InputEvent::MouseRelease { x, y, .. }
            | InputEvent::MouseMove { x, y }
                if y >= HEADER && y < bounds.height =>
            {
                let sections = self.sections.borrow();
                let point = Point::new(x, y - HEADER);
                let Some((i, section)) = sections
                    .iter()
                    .enumerate()
                    .find(|(_, section)| section.card.contains(point))
                else {
                    return PopupEventResult::Ignored;
                };
                let body = section.body;
                let x = (point.x - body.x).clamp(0., (body.width - 0.01).max(0.));
                let y = (point.y - body.y).clamp(0., (body.height - 0.01).max(0.));
                let translated = match *event {
                    InputEvent::MousePress { button, .. } => {
                        InputEvent::MousePress { x, y, button }
                    }
                    InputEvent::MouseRelease { button, .. } => {
                        InputEvent::MouseRelease { x, y, button }
                    }
                    _ => InputEvent::MouseMove { x, y },
                };
                let result = self.children[i]
                    .handle_event(&translated, Rect::new(0., 0., body.width, body.height));
                if matches!(event, InputEvent::MouseRelease { .. })
                    && !matches!(result, PopupEventResult::Ignored)
                {
                    self.focused_card = Some(i);
                    self.reveal_calendar_from
                        .set((i == CALENDAR).then_some(body.height));
                }
                result
            }
            _ => PopupEventResult::Ignored,
        }
    }

    fn pointer_left(&mut self) -> bool {
        self.children
            .iter_mut()
            .fold(false, |dirty, child| child.pointer_left() | dirty)
    }

    fn update(&mut self) -> bool {
        self.children
            .iter_mut()
            .fold(false, |dirty, child| child.update() | dirty)
    }
}

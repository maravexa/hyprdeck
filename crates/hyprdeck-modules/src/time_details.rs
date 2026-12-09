//! One time-details sidebar built from the three live bar modules and Sol.

use std::{
    cell::{Cell, RefCell},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicI64, Ordering},
    },
};

use hyprdeck_core::{
    EventResult, InputEvent, ModuleConfigSchema, MouseButton, PanelModule, Pixmap, Point,
    PopupContent, PopupEventResult, Rect, Size, ThemeContext, UpdateContext,
};

use crate::{
    lunar::{LunarConfig, Observer, ObserverPicker, picker_row, render_picker, render_picker_menu},
    render_utils as draw,
};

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

/// Shared drawer selection; retained by each child after construction.
#[derive(Default)]
pub(crate) struct GroupObserver {
    selection: Mutex<Option<(ObserverPicker, u64)>>,
    utc: AtomicI64,
}

static LAST_OBSERVER: OnceLock<Mutex<Option<Observer>>> = OnceLock::new();

thread_local! {
    // The existing generic panel API builds each real sibling popup separately.
    // Scope dependency injection to that call, never to later renders or events.
    static CONSTRUCTING: RefCell<Option<Arc<GroupObserver>>> = const { RefCell::new(None) };
}

fn with_observer<T>(group: Arc<GroupObserver>, build: impl FnOnce() -> T) -> T {
    struct Reset(Option<Arc<GroupObserver>>);
    impl Drop for Reset {
        fn drop(&mut self) {
            CONSTRUCTING.set(self.0.take());
        }
    }
    let _reset = Reset(CONSTRUCTING.replace(Some(group)));
    build()
}

pub(crate) fn drawer_observer() -> Option<Arc<GroupObserver>> {
    CONSTRUCTING.with_borrow(Clone::clone)
}

impl GroupObserver {
    pub(crate) fn utc(&self) -> i64 {
        self.utc.load(Ordering::Relaxed)
    }

    fn set_utc(&self, utc: i64) {
        self.utc.store(utc, Ordering::Relaxed);
    }

    pub(crate) fn configure(&self, config: &LunarConfig) {
        if let Ok(mut selection) = self.selection.lock()
            && selection.is_none()
        {
            let mut picker = ObserverPicker::new(config);
            if let Ok(saved) = LAST_OBSERVER.get_or_init(Mutex::default).lock()
                && let Some(observer) = saved.clone()
            {
                picker.restore(observer);
            }
            *selection = Some((picker, 0));
        }
    }

    pub(crate) fn snapshot(&self) -> Option<(Observer, u64)> {
        self.selection
            .lock()
            .ok()?
            .as_ref()
            .map(|(p, revision)| (p.current().clone(), *revision))
    }

    fn picker<T>(&self, call: impl FnOnce(&ObserverPicker) -> T) -> Option<T> {
        self.selection.lock().ok()?.as_ref().map(|(p, _)| call(p))
    }

    fn edit(&self, call: impl FnOnce(&mut ObserverPicker) -> (bool, bool)) -> (bool, bool) {
        let Ok(mut selection) = self.selection.lock() else {
            return (false, false);
        };
        let Some((picker, revision)) = selection.as_mut() else {
            return (false, false);
        };
        let (paint, changed) = call(picker);
        if changed {
            *revision = revision.wrapping_add(1);
            if let Ok(mut saved) = LAST_OBSERVER.get_or_init(Mutex::default).lock() {
                *saved = picker.memorized();
            }
        }
        (paint, changed)
    }
}

fn location_button(bounds: Rect) -> Rect {
    let x = bounds.x + (bounds.width * 0.51).min(210.);
    Rect::new(
        x,
        bounds.y + 13.,
        (bounds.x + bounds.width - x - 16.).max(1.),
        27.,
    )
}

fn location_menu(bounds: Rect) -> Rect {
    let w = (bounds.width - 32.).clamp(1., 305.);
    Rect::new(
        bounds.x + bounds.width - 16. - w,
        bounds.y + 45.,
        w,
        (bounds.height - 50.).clamp(60., 200.),
    )
}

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
        let (Some(clock), Some(calendar), Some(luna)) =
            (find("clock"), find("calendar"), find("lunar"))
        else {
            return self.0.popup_content();
        };
        TimeDetails::from_siblings(
            clock.as_ref(),
            calendar.as_ref(),
            luna.as_ref(),
            chrono::Utc::now().timestamp(),
        )
        .map(|drawer| Box::new(drawer) as Box<dyn PopupContent>)
        .or_else(|| self.0.popup_content())
    }
}

#[derive(Clone, Copy)]
struct Section {
    card: Rect,
    body: Rect,
}

struct TimeDetails {
    children: Vec<Box<dyn PopupContent>>,
    observer: Arc<GroupObserver>,
    scroll: Cell<f32>,
    scroll_limit: Cell<f32>,
    sections: RefCell<Vec<Section>>,
    focused_card: Option<usize>,
    reveal_calendar_from: Cell<Option<f32>>,
}

impl TimeDetails {
    fn from_siblings(
        clock: &dyn PanelModule,
        calendar: &dyn PanelModule,
        luna: &dyn PanelModule,
        utc: i64,
    ) -> Option<Self> {
        let group = Arc::new(GroupObserver::default());
        group.set_utc(utc);
        with_observer(group.clone(), || {
            let mut children = vec![
                clock.popup_content()?,
                calendar.popup_content()?,
                luna.popup_content()?,
            ];
            children.extend(luna.supplementary_popup_content("sol"));
            let mut drawer = Self::new(children, group);
            for child in &mut drawer.children {
                child.update();
            }
            Some(drawer)
        })
    }

    fn new(children: Vec<Box<dyn PopupContent>>, observer: Arc<GroupObserver>) -> Self {
        Self {
            children,
            observer,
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

    fn picker_event(&mut self, event: &InputEvent, bounds: Rect) -> Option<PopupEventResult> {
        let open = self.observer.picker(|p| p.open)?;
        let (paint, changed) = match *event {
            InputEvent::MouseRelease {
                x,
                y,
                button: MouseButton::Left,
            } => {
                let point = Point::new(x, y);
                if location_button(bounds).contains(point) {
                    self.observer.edit(|p| {
                        p.toggle();
                        (true, false)
                    })
                } else if open {
                    let menu = location_menu(bounds);
                    self.observer.edit(|p| {
                        let selected = if let Some(row) =
                            (0..p.row_count()).find(|&i| picker_row(menu, i).contains(point))
                        {
                            p.apply(row)
                        } else {
                            if !menu.contains(point) {
                                p.close();
                            }
                            false
                        };
                        (true, selected)
                    })
                } else {
                    return None;
                }
            }
            InputEvent::KeyPress { key, modifiers } if open => self
                .observer
                .edit(|p| p.key(key, modifiers).map_or((false, false), |v| (true, v))),
            InputEvent::MousePress { .. }
            | InputEvent::MouseMove { .. }
            | InputEvent::Scroll { .. }
                if open =>
            {
                return Some(PopupEventResult::Ignored);
            }
            _ => return None,
        };
        if changed {
            for child in &mut self.children {
                child.update();
            }
        }
        Some(if paint {
            PopupEventResult::Handled
        } else {
            PopupEventResult::Ignored
        })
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
        let title = "SpaceTime Details";
        let title_width = (location_button(bounds).x - 24.).max(1.);
        let measured = draw::measure_text_line(title, &theme.fonts.family, 22.).max(1.);
        draw::draw_text(
            canvas,
            title,
            Rect::new(16., 8., title_width, 36.),
            &theme.fonts.family,
            22. * (title_width / measured).min(1.),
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
        self.observer.picker(|p| {
            render_picker(canvas, theme, location_button(bounds), p);
            render_picker_menu(canvas, theme, location_menu(bounds), p);
        });
    }

    fn handle_event(&mut self, event: &InputEvent, bounds: Rect) -> PopupEventResult {
        if let Some(result) = self.picker_event(event, bounds) {
            return result;
        }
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
        self.observer.set_utc(chrono::Utc::now().timestamp());
        let (paint, _) = self.observer.edit(ObserverPicker::poll);
        self.children
            .iter_mut()
            .fold(paint, |dirty, child| child.update() | dirty)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{Datelike, Timelike};
    use hyprdeck_core::popup::with_scale;

    #[test]
    fn one_location_changes_clock_calendar_and_both_sky_cards_in_grouped_drawer() {
        let modules: Vec<_> = ["clock", "calendar", "lunar"]
            .into_iter()
            .map(|id| {
                crate::create_module(id, toml::toml! { _time_details_group = true }.into()).unwrap()
            })
            .collect();
        // Tokyo has already rolled over while configured Rochester has not.
        let instant = chrono::DateTime::parse_from_rfc3339("2026-12-08T16:00:00Z")
            .unwrap()
            .timestamp();
        let new_drawer = || {
            TimeDetails::from_siblings(
                modules[0].as_ref(),
                modules[1].as_ref(),
                modules[2].as_ref(),
                instant,
            )
            .unwrap()
        };
        let mut drawer = new_drawer();
        let theme = crate::lunar::tests::test_theme();
        let bounds = Rect::new(0., 0., 412., 1100.);
        let tap = |point: Point| InputEvent::MouseRelease {
            x: point.x,
            y: point.y,
            button: MouseButton::Left,
        };
        let click_menu = |drawer: &mut TimeDetails, row| {
            assert!(matches!(
                drawer.handle_event(&tap(location_button(bounds).center()), bounds),
                PopupEventResult::Handled
            ));
            assert!(matches!(
                drawer.handle_event(
                    &tap(picker_row(location_menu(bounds), row).center()),
                    bounds
                ),
                PopupEventResult::Handled
            ));
        };
        // Reset any transient grouped observer, and clear it before exiting.
        click_menu(&mut drawer, 0);
        let (before, _) = drawer.observer.snapshot().unwrap();
        let (before_time, before_zone) = before.civil_time(instant);
        assert_eq!(before_zone, "EST");
        assert_eq!((before_time.day(), before_time.hour()), (8, 11));

        let raster = |drawer: &TimeDetails, scale| {
            let mut pixels = Pixmap::new(412 * scale, 1100 * scale).unwrap();
            with_scale(scale as f32, || drawer.render(&mut pixels, &theme, bounds));
            pixels
        };
        let old = [raster(&drawer, 1), raster(&drawer, 2)];
        assert_eq!(drawer.sections.borrow().len(), 4);
        click_menu(&mut drawer, 6); // Tokyo is the seventh quick row.
        let (after, _) = drawer.observer.snapshot().unwrap();
        let (after_time, after_zone) = after.civil_time(instant);
        assert_eq!(after_zone, "JST");
        assert_eq!((after_time.day(), after_time.hour()), (9, 1));
        for (i, old) in old.iter().enumerate() {
            let scale = i + 1;
            let new = raster(&drawer, scale as u32);
            for section in drawer.sections.borrow().iter() {
                let from = ((section.body.y + HEADER) as usize + 4) * 412 * 4 * scale * scale;
                let to = from + (section.body.height as usize - 8) * 412 * 4 * scale * scale;
                assert_ne!(
                    &old.data()[from..to],
                    &new.data()[from..to],
                    "each real child redraws at {scale}x"
                );
            }
        }
        let reopened = new_drawer();
        assert_eq!(reopened.observer.snapshot().unwrap().0.label, "Tokyo");
        click_menu(&mut drawer, 0);
        assert_eq!(
            new_drawer().observer.snapshot().unwrap().0.label,
            "Rochester, NY"
        );
    }
}

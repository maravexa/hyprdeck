//! One SpaceTime sidebar built from the live bar modules and Sol.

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
const WEATHER: usize = 2;
const MODULE_IDS: [&str; 4] = ["clock", "calendar", "lunar", "weather"];
const CALENDAR: usize = 1;
const HEADER: f32 = 52.;
const MARGIN: f32 = 12.;
const INSET: f32 = 6.;
const GAP: f32 = 8.;

macro_rules! focus_metric {
    ($kind:ident: $fallback:ident; $($value:ident = $label:literal),+ $(,)?) => {
        #[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
        pub(crate) enum $kind { #[default] $fallback, $($value),+ }
        impl $kind {
            fn parse(value: Option<&toml::Value>) -> Self {
                match value.and_then(toml::Value::as_str) {
                    $(Some($label) => Self::$value,)+
                    _ => Self::$fallback,
                }
            }
        }
    }
}
focus_metric!(ClockFocus: None; Timezone = "timezone", Utc = "utc");
focus_metric!(CalendarFocus: Year; Today = "today", Selected = "selected", None = "none");
focus_metric!(WeatherFocus: Source; Temperature = "temperature", Conditions = "conditions", None = "none");
focus_metric!(LunaFocus: Illumination; Phase = "phase", Altitude = "altitude", None = "none");
focus_metric!(SolFocus: NextEvent; Daylight = "daylight", Altitude = "altitude", None = "none");

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct FocusConfig {
    pub clock: ClockFocus,
    pub calendar: CalendarFocus,
    pub weather: WeatherFocus,
    pub luna: LunaFocus,
    pub sol: SolFocus,
}

impl FocusConfig {
    pub(crate) fn parse(t: &toml::Value) -> Self {
        let t = t.get("focus").unwrap_or(t);
        Self {
            clock: ClockFocus::parse(t.get("clock")),
            calendar: CalendarFocus::parse(t.get("calendar")),
            weather: WeatherFocus::parse(t.get("weather")),
            luna: LunaFocus::parse(t.get("luna")),
            sol: SolFocus::parse(t.get("sol")),
        }
    }
}

pub(crate) fn config_schema() -> ModuleConfigSchema {
    use hyprdeck_core::{ConfigField, ConfigFieldType};
    let choice = |key: &str, label: &str, options: &[(&str, &str)]| ConfigField {
        key: format!("focus.{key}"),
        label: label.to_owned(),
        description: "Readout shown on the right of this SpaceTime card heading.".to_owned(),
        field_type: ConfigFieldType::LabeledChoice {
            options: options
                .iter()
                .map(|(value, _)| (*value).to_owned())
                .collect(),
            labels: options
                .iter()
                .map(|(_, label)| (*label).to_owned())
                .collect(),
            default: options[0].0.to_owned(),
        },
    };
    ModuleConfigSchema {
        module_id: ID.to_owned(),
        fields: vec![
            choice(
                "clock",
                "Clock header",
                &[
                    ("none", "None"),
                    ("timezone", "Time zone"),
                    ("utc", "UTC time"),
                ],
            ),
            choice(
                "calendar",
                "Calendar header",
                &[
                    ("year", "Displayed year"),
                    ("today", "Today"),
                    ("selected", "Selected date"),
                    ("none", "None"),
                ],
            ),
            choice(
                "weather",
                "Weather header",
                &[
                    ("source", "Data source"),
                    ("temperature", "Temperature"),
                    ("conditions", "Current conditions"),
                    ("none", "None"),
                ],
            ),
            choice(
                "luna",
                "Luna header",
                &[
                    ("illumination", "Percent illuminated"),
                    ("phase", "Moon phase"),
                    ("altitude", "Altitude"),
                    ("none", "None"),
                ],
            ),
            choice(
                "sol",
                "Sol header",
                &[
                    ("next_event", "Next sunrise or sunset"),
                    ("daylight", "Daylight duration"),
                    ("altitude", "Altitude"),
                    ("none", "None"),
                ],
            ),
        ],
    }
}

/// Draw a measured, right-aligned secondary readout without ever invading adjacent controls.
pub(crate) fn draw_focus(
    canvas: &mut Pixmap,
    theme: &ThemeContext,
    bounds: Rect,
    text: &str,
    ink: [u8; 4],
) {
    if text.is_empty() || bounds.width < 20. {
        return;
    }
    let font = &theme.fonts.family;
    let natural = draw::measure_text_line(text, font, 12.).max(1.);
    let size = (12. * ((bounds.width - 2.) / natural)).clamp(9., 12.);
    let measured = |label: &str| draw::measure_text_line(label, font, size).ceil() + 1.;
    let mut short = String::new();
    let label = if measured(text) <= bounds.width {
        text
    } else {
        for (end, _) in text.char_indices().skip(1) {
            let candidate = format!("{}…", &text[..end]);
            if measured(&candidate) > bounds.width {
                break;
            }
            short = candidate;
        }
        if short.is_empty() {
            return;
        }
        &short
    };
    let width = measured(label);
    draw::draw_text(
        canvas,
        label,
        Rect::new(
            bounds.x + bounds.width - width,
            bounds.y,
            width,
            bounds.height,
        ),
        font,
        size,
        ink,
    );
}

/// Shared drawer selection; retained by each child after construction.
#[derive(Default)]
pub(crate) struct GroupObserver {
    pub focus: FocusConfig,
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

pub(crate) fn selected_observer(config: &LunarConfig) -> Observer {
    LAST_OBSERVER
        .get_or_init(Mutex::default)
        .lock()
        .ok()
        .and_then(|observer| observer.clone())
        .unwrap_or_else(|| Observer::from_config(config))
}

impl GroupObserver {
    #[cfg(test)]
    pub(crate) fn testing_focus(focus: FocusConfig) -> Self {
        Self {
            focus,
            ..Default::default()
        }
    }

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
pub(crate) struct TimeTrigger(Box<dyn PanelModule>, FocusConfig);

impl TimeTrigger {
    pub fn new(module: Box<dyn PanelModule>, focus: FocusConfig) -> Self {
        Self(module, focus)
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
            self.1,
        )
        .map(|mut drawer| {
            if let Some(weather) = find("weather") {
                let weather = with_observer(drawer.observer.clone(), || weather.popup_content());
                if let Some(mut weather) = weather {
                    weather.update();
                    drawer.children.insert(WEATHER, weather);
                    drawer.has_weather = true;
                    drawer.reveal_weather.set(self.id() == "weather");
                }
            }
            Box::new(drawer) as Box<dyn PopupContent>
        })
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
    hover: Option<usize>,
    reveal_calendar_from: Cell<Option<f32>>,
    reveal_weather: Cell<bool>,
    has_weather: bool,
}

impl TimeDetails {
    fn from_siblings(
        clock: &dyn PanelModule,
        calendar: &dyn PanelModule,
        luna: &dyn PanelModule,
        utc: i64,
        focus: FocusConfig,
    ) -> Option<Self> {
        let group = Arc::new(GroupObserver {
            focus,
            ..Default::default()
        });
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
            hover: None,
            reveal_calendar_from: Cell::new(None),
            reveal_weather: Cell::new(false),
            has_weather: false,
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
        if self.reveal_weather.replace(false)
            && let Some(weather) = sections.get(WEATHER)
        {
            offset = (weather.card.y - MARGIN).min(limit).max(0.);
        }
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
            if let Some(old) = self.hover.take() {
                self.children[old].pointer_left();
            }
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
        draw::fill_rect(
            canvas,
            bounds,
            crate::render_utils::dim_color(theme.colors.drawer.background, 235. / 255.),
        );
        let title = "SpaceTime Details";
        let title_width = (location_button(bounds).x - 24.).max(1.);
        let measured = draw::measure_text_line(title, &theme.fonts.family, 22.).max(1.);
        draw::draw_text(
            canvas,
            title,
            Rect::new(16., 8., title_width, 36.),
            &theme.fonts.family,
            22. * (title_width / measured).min(1.),
            theme.colors.drawer.foreground,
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
            draw::paint_detail_card(
                &mut list,
                card,
                theme,
                if self.hover == Some(i) {
                    draw::DetailCardState::Hovered
                } else {
                    draw::DetailCardState::Resting
                },
            );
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
                crate::render_utils::dim_color(theme.colors.drawer.separator, 210. / 255.),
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
        let before = self.hover;
        if let InputEvent::MouseMove { x, y } = *event {
            let picker_open = self.observer.picker(|p| p.open).unwrap_or(false);
            self.hover = if !picker_open && y >= HEADER && y < bounds.height {
                let point = Point::new(x, y - HEADER);
                self.sections
                    .borrow()
                    .iter()
                    .position(|section| section.card.contains(point))
            } else {
                None
            };
            if before != self.hover
                && let Some(old) = before
            {
                self.children[old].pointer_left();
            }
        }
        let hover_changed = before != self.hover;
        let repaint = |result| {
            if hover_changed && matches!(result, PopupEventResult::Ignored) {
                PopupEventResult::Handled
            } else {
                result
            }
        };
        if let Some(result) = self.picker_event(event, bounds) {
            return repaint(result);
        }
        repaint(match *event {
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
                        if i == WEATHER
                            && self.has_weather
                            && body.height <= crate::spacetime_weather::SUMMARY
                        {
                            self.reveal_weather.set(true);
                        }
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
                    return repaint(PopupEventResult::Ignored);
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
                    if i == WEATHER
                        && self.has_weather
                        && body.height <= crate::spacetime_weather::SUMMARY
                    {
                        self.reveal_weather.set(true);
                    }
                }
                result
            }
            _ => PopupEventResult::Ignored,
        })
    }

    fn pointer_left(&mut self) -> bool {
        self.children
            .iter_mut()
            .fold(self.hover.take().is_some(), |dirty, child| {
                child.pointer_left() | dirty
            })
    }

    fn update(&mut self) -> bool {
        self.update_at(chrono::Utc::now())
    }

    fn update_at(&mut self, utc: chrono::DateTime<chrono::Utc>) -> bool {
        self.observer.set_utc(utc.timestamp());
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

    static OBSERVER_TEST_MUTEX: Mutex<()> = Mutex::new(());

    #[test]
    fn normal_grouped_calendar_popup_redraws_across_rochester_midnight() {
        use hyprdeck_core::PopupState;
        let _guard = OBSERVER_TEST_MUTEX.lock().unwrap();
        let modules: Vec<_> = ["clock", "calendar", "lunar"]
            .into_iter()
            .map(|id| {
                crate::create_module(id, toml::toml! { _time_details_group = true }.into()).unwrap()
            })
            .collect();
        let open = || {
            let mut state = PopupState::new();
            state.open(
                "calendar".into(),
                modules[1].grouped_popup_content(&modules).unwrap(),
            );
            state
        };
        let early = chrono::DateTime::parse_from_rfc3339("2026-12-09T04:59:59Z")
            .unwrap()
            .to_utc();
        let late = early + chrono::Duration::seconds(1);
        let mut live = open();
        let theme = crate::lunar::tests::test_theme();
        let b = Rect::new(0., 0., 412., 1100.);
        let calendar_pixels = |popup: &mut PopupState| {
            let mut image = Pixmap::new(412, 1100).unwrap();
            popup.render(&mut image, &theme, b);
            image.data()[232 * 412 * 4..455 * 412 * 4].to_vec()
        };
        live.update_at(early);
        let before = calendar_pixels(&mut live);
        assert!(live.update_at(late));
        assert!(live.dirty);
        let after = calendar_pixels(&mut live);
        assert!(before != after, "the open Calendar redraws after midnight");
        let mut reopened = open();
        reopened.update_at(late);
        assert!(
            after == calendar_pixels(&mut reopened),
            "the open drawer matches a freshly opened Calendar"
        );
    }

    #[test]
    fn selectable_schema_modes_round_trip_to_independent_group_readouts() {
        let value: toml::Value = toml::from_str(
            r#"
            [focus]
            clock = "utc"
            calendar = "today"
            weather = "conditions"
            luna = "phase"
            sol = "daylight"
        "#,
        )
        .unwrap();
        let config = FocusConfig::parse(&value);
        assert_eq!(
            config,
            FocusConfig {
                clock: ClockFocus::Utc,
                calendar: CalendarFocus::Today,
                weather: WeatherFocus::Conditions,
                luna: LunaFocus::Phase,
                sol: SolFocus::Daylight,
            }
        );
        let invalid: toml::Value = toml::from_str(
            r#"
            [focus]
            calendar = "bad"
            weather = 7
            luna = "none"
        "#,
        )
        .unwrap();
        assert_eq!(
            FocusConfig::parse(&invalid),
            FocusConfig {
                luna: LunaFocus::None,
                ..Default::default()
            }
        );
        let schema = config_schema();
        assert_eq!(schema.fields.len(), 5);
        for field in schema.fields {
            assert!(field.key.starts_with("focus."));
            if let hyprdeck_core::ConfigFieldType::LabeledChoice {
                options,
                labels,
                default,
            } = field.field_type
            {
                assert_eq!(options.len(), labels.len());
                assert!(options.iter().any(|v| v == "none"));
                assert_eq!(options[0], default);
            } else {
                panic!("editor must expose choices");
            }
        }
    }

    #[test]
    fn alternative_header_readouts_stay_in_their_title_rows_at_both_densities() {
        let mk = |id| {
            crate::create_module(id, toml::toml! { _time_details_group = true }.into()).unwrap()
        };
        let (clock, calendar, luna) = (mk("clock"), mk("calendar"), mk("lunar"));
        let instant = chrono::DateTime::parse_from_rfc3339("2026-12-08T16:00:00Z")
            .unwrap()
            .timestamp();
        let theme = crate::lunar::tests::test_theme();
        let baseline = TimeDetails::from_siblings(
            clock.as_ref(),
            calendar.as_ref(),
            luna.as_ref(),
            instant,
            FocusConfig::default(),
        )
        .unwrap();
        let alt = TimeDetails::from_siblings(
            clock.as_ref(),
            calendar.as_ref(),
            luna.as_ref(),
            instant,
            FocusConfig {
                clock: ClockFocus::Utc,
                calendar: CalendarFocus::Today,
                luna: LunaFocus::Phase,
                sol: SolFocus::Daylight,
                ..FocusConfig::default()
            },
        )
        .unwrap();
        let bounds = Rect::new(0., 0., 412., 1100.);
        for scale in [1, 2] {
            let render = |drawer: &TimeDetails| {
                let mut pix = Pixmap::new(412 * scale, 1100 * scale).unwrap();
                with_scale(scale as f32, || drawer.render(&mut pix, &theme, bounds));
                pix
            };
            let a = render(&baseline);
            let b = render(&alt);
            let crop = |pix: &Pixmap, section: Section, range: std::ops::Range<usize>| {
                let sy = ((section.body.y + HEADER + 1.) * scale as f32) as usize;
                let w = pix.width() as usize;
                (sy..sy + 19 * scale as usize)
                    .flat_map(|y| {
                        &pix.data()[(y * w + range.start * scale as usize) * 4
                            ..(y * w + range.end * scale as usize) * 4]
                    })
                    .copied()
                    .collect::<Vec<_>>()
            };
            for i in 0..4 {
                let x = if i < 2 { 250..385 } else { 72..230 };
                assert!(
                    crop(&a, baseline.sections.borrow()[i], x.clone())
                        != crop(&b, alt.sections.borrow()[i], x),
                    "card {i} at {scale}x"
                );
                if i >= 2 {
                    assert!(
                        crop(&a, baseline.sections.borrow()[i], 330..388)
                            == crop(&b, alt.sections.borrow()[i], 330..388),
                        "angle remains fixed in card {i} at {scale}x"
                    );
                }
            }
            if scale == 1
                && let Ok(dir) = std::env::var("HYPRDECK_FOCUS_PROOF")
            {
                a.save_png(std::path::Path::new(&dir).join("SpaceTime-default-focus.png"))
                    .unwrap();
                b.save_png(std::path::Path::new(&dir).join("SpaceTime-alternative-focus.png"))
                    .unwrap();
            }
        }
    }

    #[test]
    fn one_location_changes_clock_calendar_and_both_sky_cards_in_grouped_drawer() {
        let _guard = OBSERVER_TEST_MUTEX.lock().unwrap();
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
                FocusConfig::default(),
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

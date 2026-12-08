//! Calendar module — displays the current date.
//!
//! Supports three display systems: Gregorian (default), Discordian, and Custom.
//! The popup renders an interactive month/season grid in Time Details.

use chrono::{DateTime, Datelike as _, Local, NaiveDate, Weekday};
use serde::Deserialize;

use hyprdeck_core::{
    ConfigField, ConfigFieldType, EventResult, InputEvent, ModuleConfigSchema, MouseButton,
    PanelModule, Pixmap, Point, PopupContent, PopupEventResult, Rect, Size, ThemeContext,
    UpdateContext,
};

use crate::render_utils;

mod model;
use model::{DiscordianDate, FederalHoliday, Period, View, to_discordian};

// ── Config ─────────────────────────────────────────────────────────────────────

/// Calendar system used for date display.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CalendarSystem {
    #[default]
    Gregorian,
    Discordian,
    Custom,
}

/// Configuration for the calendar / date display module.
#[derive(Debug, Deserialize)]
pub struct CalendarConfig {
    /// Calendar system to display.
    #[serde(default)]
    pub system: CalendarSystem,
    /// Show week numbers in the grid.
    #[serde(default)]
    pub show_week_numbers: bool,
    /// First day of the week: "monday" or "sunday".
    #[serde(default = "default_first_day")]
    pub first_day: String,
    /// Number of letters displayed in a weekday heading.
    #[serde(default)]
    pub weekday_labels: WeekdayLabels,
    /// Custom strftime format for Gregorian display (overrides default).
    pub date_format: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum WeekdayLabels {
    #[default]
    Short,
    Single,
}

impl Default for CalendarConfig {
    fn default() -> Self {
        Self {
            system: CalendarSystem::default(),
            show_week_numbers: false,
            first_day: default_first_day(),
            weekday_labels: WeekdayLabels::default(),
            date_format: None,
        }
    }
}

fn default_first_day() -> String {
    "monday".to_owned()
}

// ── Module ─────────────────────────────────────────────────────────────────────

/// Runtime state for the calendar / date display module.
pub struct CalendarModule {
    config: CalendarConfig,
    fill_popup_width: bool,
    /// Cached display string; explicit time-bearing formats can change within a day.
    display_text: String,
    /// Date at which `display_text` was last computed.
    last_date: Option<NaiveDate>,
}

impl CalendarModule {
    pub fn new(config: CalendarConfig) -> Self {
        CalendarModule {
            config,
            fill_popup_width: false,
            display_text: String::new(),
            last_date: None,
        }
    }

    pub(crate) fn new_time_details(mut config: CalendarConfig) -> Self {
        if config
            .date_format
            .as_ref()
            .is_none_or(|format| format.trim().is_empty())
        {
            config.date_format = Some("%Y-%m-%d".to_owned());
        }
        let mut module = Self::new(config);
        module.fill_popup_width = true;
        module
    }

    fn panel_font(theme: &ThemeContext) -> (&str, f32) {
        (
            theme
                .fonts
                .bold_family
                .as_deref()
                .unwrap_or(&theme.fonts.family),
            render_utils::effective_font_size(theme.icon_slot_size, theme.fonts.size),
        )
    }

    fn compute_display(config: &CalendarConfig, now: DateTime<Local>) -> String {
        let date = now.date_naive();
        if matches!(config.system, CalendarSystem::Discordian) {
            return to_discordian(date);
        }
        if let Some(format) = &config.date_format
            && !format.trim().is_empty()
        {
            let items: Vec<_> = chrono::format::StrftimeItems::new(format).collect();
            if !items
                .iter()
                .any(|item| matches!(item, chrono::format::Item::Error))
            {
                return now.format_with_items(items.iter()).to_string();
            }
        }
        let fallback = match config.system {
            CalendarSystem::Gregorian => "%A, %B %-d, %Y",
            _ => "%Y-%m-%d",
        };
        date.format(fallback).to_string()
    }
}

impl PanelModule for CalendarModule {
    fn id(&self) -> &str {
        "calendar"
    }

    fn desired_size(&self, theme: &ThemeContext) -> Size {
        let sample = if self.display_text.is_empty() {
            "Wednesday, January 01, 2000"
        } else {
            self.display_text.as_str()
        };
        let (font, font_size) = Self::panel_font(theme);
        let h = (font_size * 1.2).ceil() + theme.padding.top + theme.padding.bottom;
        let w = render_utils::measure_text_line(sample, font, font_size).ceil()
            + theme.padding.left
            + theme.padding.right
            + 2.0;
        Size::new(w, h)
    }

    fn update(&mut self, ctx: &UpdateContext<'_>) -> bool {
        let today = ctx.now.date_naive();
        let dynamic = self.config.date_format.is_some()
            && !matches!(self.config.system, CalendarSystem::Discordian);
        if !dynamic && self.last_date == Some(today) {
            return false;
        }
        let new_text = Self::compute_display(&self.config, ctx.now);
        self.last_date = Some(today);
        if new_text != self.display_text {
            self.display_text = new_text;
            true
        } else {
            false
        }
    }

    fn render(&self, canvas: &mut Pixmap, theme: &ThemeContext, bounds: Rect) {
        let (font, font_size) = Self::panel_font(theme);
        render_utils::draw_text_centered(
            canvas,
            &self.display_text,
            bounds,
            font,
            font_size,
            theme.colors.foreground,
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
        Some(Box::new(CalendarPopup::for_date(
            &self.config,
            self.fill_popup_width,
            false,
            self.last_date.unwrap_or_else(|| Local::now().date_naive()),
        )))
    }

    fn supplementary_popup_content(&self, id: &str) -> Option<Box<dyn PopupContent>> {
        (id == "calendar-expanded" && self.fill_popup_width).then(|| {
            Box::new(CalendarPopup::for_date(
                &self.config,
                true,
                true,
                self.last_date.unwrap_or_else(|| Local::now().date_naive()),
            )) as Box<dyn PopupContent>
        })
    }

    fn config_schema(&self) -> ModuleConfigSchema {
        ModuleConfigSchema {
            module_id: self.id().to_owned(),
            fields: vec![
                ConfigField {
                    key: "system".to_owned(),
                    label: "Calendar system".to_owned(),
                    description: "Which calendar system to display.".to_owned(),
                    field_type: ConfigFieldType::Choice {
                        options: vec![
                            "gregorian".to_owned(),
                            "discordian".to_owned(),
                            "custom".to_owned(),
                        ],
                        default: "gregorian".to_owned(),
                    },
                },
                ConfigField {
                    key: "date_format".to_owned(),
                    label: "Date format".to_owned(),
                    description: "Optional strftime format string for the date display.".to_owned(),
                    field_type: ConfigFieldType::Text {
                        default: String::new(),
                    },
                },
                ConfigField {
                    key: "show_week_numbers".to_owned(),
                    label: "Show week numbers".to_owned(),
                    description: "Display ISO week numbers in the calendar grid.".to_owned(),
                    field_type: ConfigFieldType::Boolean { default: false },
                },
                ConfigField {
                    key: "weekday_labels".to_owned(),
                    label: "Weekday labels".to_owned(),
                    description: "Use three letters (short) or one letter (single) for weekdays."
                        .to_owned(),
                    field_type: ConfigFieldType::Choice {
                        options: vec!["short".to_owned(), "single".to_owned()],
                        default: "short".to_owned(),
                    },
                },
                ConfigField {
                    key: "first_day".to_owned(),
                    label: "First day of week".to_owned(),
                    description: "Whether the week starts on Monday or Sunday.".to_owned(),
                    field_type: ConfigFieldType::Choice {
                        options: vec!["monday".to_owned(), "sunday".to_owned()],
                        default: "monday".to_owned(),
                    },
                },
            ],
        }
    }
}

// ── Calendar popup ─────────────────────────────────────────────────────────────

const CYAN: [u8; 4] = [106, 222, 250, 255];
const GRID: [u8; 4] = [101, 137, 168, 112];
const DETAIL_BG: [u8; 4] = [7, 23, 44, 126];
const MENU_BG: [u8; 4] = [15, 32, 55, 255];
const EMPHASIS: [u8; 4] = [55, 138, 175, 88];
const HEADER: f32 = 36.;
const WEEKDAY_HEADER: f32 = 26.;
const MENU_ROW: f32 = 28.;
const MENU_HEIGHT: f32 = 2. * MENU_ROW + 4.;
const TIB_ROW: f32 = 28.;
const DETAIL_GAP: f32 = 8.;
const DETAIL_HEIGHT: f32 = 76.;
const EXTRA_DETAIL_LINE: f32 = 20.;
const INSET: f32 = 6.;

pub struct CalendarPopup {
    today: NaiveDate,
    selected: NaiveDate,
    view: View,
    period: Period,
    cells: Vec<Option<NaiveDate>>,
    federal: Vec<FederalHoliday>,
    expanded: bool,
    menu_focus: Option<View>,
    hover: Option<CalendarAction>,
    spacious: bool,
    first_day: Weekday,
    show_week_numbers: bool,
    weekday_labels: WeekdayLabels,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum CalendarAction {
    Heading,
    Previous,
    Next,
    Select(NaiveDate),
    Collapse,
    Choose(View),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum DetailTone {
    Date,
    Federal,
    Discordian,
    Note,
}

#[derive(Clone, Copy)]
struct CalendarLayout {
    period: Rect,
    heading: Rect,
    previous: Rect,
    next: Rect,
    year: Rect,
    grid: Rect,
    cell_width: f32,
    cell_height: f32,
    week_number_width: f32,
    menu: Rect,
    tib: Rect,
    details: Rect,
}

impl CalendarLayout {
    fn weekday_cell(self, column: usize) -> Rect {
        Rect::new(
            self.grid.x + self.week_number_width + column as f32 * self.cell_width,
            self.grid.y,
            self.cell_width,
            WEEKDAY_HEADER,
        )
    }

    fn day_cell(self, column: usize, row: usize) -> Rect {
        Rect::new(
            self.weekday_cell(column).x,
            self.grid.y + WEEKDAY_HEADER + row as f32 * self.cell_height,
            self.cell_width,
            self.cell_height,
        )
    }

    fn menu_row(self, index: usize) -> Rect {
        Rect::new(
            self.menu.x + 2.,
            self.menu.y + 2. + index as f32 * MENU_ROW,
            self.menu.width - 4.,
            MENU_ROW,
        )
    }

    fn collapse(self) -> Rect {
        Rect::new(
            self.details.x + self.details.width - 36.,
            self.details.y,
            36.,
            30.,
        )
    }
}

impl CalendarPopup {
    pub fn new(system: &CalendarSystem) -> Self {
        let config = CalendarConfig {
            system: system.clone(),
            ..CalendarConfig::default()
        };
        Self::for_date(&config, false, false, Local::now().date_naive())
    }

    fn for_date(config: &CalendarConfig, spacious: bool, expanded: bool, today: NaiveDate) -> Self {
        let view = if matches!(config.system, CalendarSystem::Discordian) {
            View::Discordian
        } else {
            View::Gregorian
        };
        let period = view.period(today);
        let first_day = if config.first_day.eq_ignore_ascii_case("sunday") {
            Weekday::Sun
        } else {
            Weekday::Mon
        };
        Self {
            today,
            selected: today,
            view,
            period,
            cells: period.grid(first_day),
            federal: period.holidays(),
            expanded,
            menu_focus: None,
            hover: None,
            spacious,
            first_day,
            show_week_numbers: config.show_week_numbers,
            weekday_labels: config.weekday_labels,
        }
    }

    fn select(&mut self, date: NaiveDate) {
        self.selected = date;
        let period = self.view.period(date);
        if period != self.period {
            self.period = period;
            self.cells = period.grid(self.first_day);
            self.federal = period.holidays();
        }
    }

    fn cell_height(&self) -> f32 {
        match (self.view, self.spacious) {
            (View::Gregorian, true) => 34.,
            (View::Gregorian, false) => 22.,
            (View::Discordian, true) => 20.,
            (View::Discordian, false) => 18.,
        }
    }

    fn layout(&self, bounds: Rect) -> CalendarLayout {
        let left = bounds.x + INSET;
        let right = bounds.x + bounds.width - INSET;
        let width = (right - left).max(0.);
        let arrow = 24.;
        let center = bounds.x + bounds.width / 2.;
        // Leave space for Calendar + chevron and YOLD 0000 even in a narrow popup.
        let half_period = ((bounds.width / 2.) - 103.).clamp(24., 68.);
        let period = Rect::new(center - half_period, bounds.y, 2. * half_period, HEADER);
        let previous = Rect::new(period.x - arrow, bounds.y, arrow, HEADER);
        let next = Rect::new(center + half_period, bounds.y, arrow, HEADER);
        // Paint the menu over the calendar. Its visibility is not a layout input.
        let menu = Rect::new(left, bounds.y + HEADER, 172.0_f32.min(width), MENU_HEIGHT);
        let rows = self.cells.len() / self.period.cols();
        let cell_height = self.cell_height();
        let grid_height = WEEKDAY_HEADER + rows as f32 * cell_height;
        let grid = Rect::new(left, bounds.y + HEADER, width, grid_height);
        let week_number_width = if self.show_week_numbers && self.view == View::Gregorian {
            23.
        } else {
            0.
        };
        let tib = Rect::new(
            left,
            grid.y + grid_height,
            width,
            if self.period.intercalary().is_some() {
                TIB_ROW
            } else {
                0.
            },
        );
        let details = Rect::new(
            left,
            tib.y + tib.height + DETAIL_GAP,
            width,
            if self.expanded {
                DETAIL_HEIGHT + self.details().len().saturating_sub(3) as f32 * EXTRA_DETAIL_LINE
            } else {
                0.
            },
        );
        CalendarLayout {
            period,
            heading: Rect::new(left, bounds.y, (previous.x - left).max(0.), HEADER),
            previous,
            next,
            year: Rect::new(
                next.x + next.width,
                bounds.y,
                (right - next.x - next.width).max(0.),
                HEADER,
            ),
            grid,
            cell_width: (width - week_number_width).max(0.) / self.period.cols() as f32,
            cell_height,
            week_number_width,
            menu,
            tib,
            details,
        }
    }

    fn federal_on(&self, date: NaiveDate) -> Option<FederalHoliday> {
        self.federal
            .iter()
            .copied()
            .find(|holiday| holiday.is_on(date))
    }

    fn details(&self) -> Vec<(DetailTone, String)> {
        use DetailTone::{Date, Discordian, Federal, Note};

        let date = self.selected;
        let dd = DiscordianDate::from_gregorian(date);
        let federal = self.federal_on(date);
        let holy_day = dd.holiday();
        let gregorian = date.format("%A, %B %-d, %Y").to_string();
        let mut lines = Vec::with_capacity(5);
        lines.push((
            Date,
            if self.view == View::Gregorian {
                gregorian.clone()
            } else {
                to_discordian(date)
            },
        ));
        if let Some(name) = holy_day {
            let name = if dd == DiscordianDate::StTib && self.view == View::Discordian {
                "Leap day between Chaos 59 and 60"
            } else {
                name
            };
            lines.push((Discordian, name.to_owned()));
        }
        if let Some(holiday) = federal {
            let name = if holiday.actual == date {
                holiday.name.to_owned()
            } else {
                format!("{} (observed)", holiday.name)
            };
            lines.push((Federal, name));
            if holiday.actual != holiday.observed {
                let description = if holiday.actual == date {
                    format!(
                        "Federally observed {}",
                        holiday.observed.format("%a, %b %-d, %Y")
                    )
                } else {
                    format!(
                        "Holiday falls on {}",
                        holiday.actual.format("%a, %b %-d, %Y")
                    )
                };
                lines.push((Note, description));
            } else if self.view == View::Gregorian && holy_day.is_none() {
                lines.push((Note, "U.S. federal holiday".to_owned()));
            }
        }
        if federal.is_none() && holy_day.is_none() {
            lines.push((Note, "No U.S. federal or Discordian holiday".to_owned()));
        }
        if self.view == View::Discordian {
            lines.push((Note, gregorian));
        } else if dd == DiscordianDate::StTib {
            lines.push((Note, "Leap day between Chaos 59 and 60".to_owned()));
        }
        lines
    }

    fn hit(&self, point: Point, layout: CalendarLayout) -> Option<CalendarAction> {
        if !self.spacious {
            return None;
        }
        if layout.heading.contains(point) {
            return Some(CalendarAction::Heading);
        }
        if self.menu_focus.is_some() {
            return [View::Gregorian, View::Discordian]
                .into_iter()
                .enumerate()
                .find(|(i, _)| layout.menu_row(*i).contains(point))
                .map(|(_, view)| CalendarAction::Choose(view));
        }
        if layout.previous.contains(point) {
            return Some(CalendarAction::Previous);
        }
        if layout.next.contains(point) {
            return Some(CalendarAction::Next);
        }
        if self.expanded && layout.collapse().contains(point) {
            return Some(CalendarAction::Collapse);
        }
        if layout.tib.contains(point)
            && let Some(tib) = self.period.intercalary()
        {
            return Some(CalendarAction::Select(tib));
        }
        if layout.grid.contains(point) && layout.cell_width > 0. {
            let cols = self.period.cols();
            let x = point.x - layout.grid.x - layout.week_number_width;
            let y = point.y - layout.grid.y - WEEKDAY_HEADER;
            if x >= 0. && y >= 0. {
                let column = ((x / layout.cell_width) as usize).min(cols - 1);
                let row = (y / layout.cell_height) as usize;
                return self
                    .cells
                    .get(row * cols + column)
                    .copied()
                    .flatten()
                    .map(CalendarAction::Select);
            }
        }
        None
    }

    fn activate(&mut self, action: CalendarAction) {
        self.hover = None;
        match action {
            CalendarAction::Heading if !self.expanded => self.expanded = true,
            CalendarAction::Heading => {
                self.menu_focus = if self.menu_focus.is_some() {
                    None
                } else {
                    Some(self.view)
                };
            }
            CalendarAction::Previous | CalendarAction::Next => {
                if let Some(date) = self
                    .view
                    .jump(self.selected, action == CalendarAction::Next)
                {
                    self.select(date);
                }
            }
            CalendarAction::Select(date) => {
                self.expanded = true;
                self.select(date);
            }
            CalendarAction::Collapse => {
                self.expanded = false;
                self.menu_focus = None;
            }
            CalendarAction::Choose(view) => {
                self.view = view;
                self.menu_focus = None;
                self.select(self.selected);
            }
        }
    }

    fn keyboard(&mut self, key: u32) -> PopupEventResult {
        const ESCAPE: u32 = 0xff1b;
        const RETURN: u32 = 0xff0d;
        const SPACE: u32 = 0x20;
        const HOME: u32 = 0xff50;
        const LEFT: u32 = 0xff51;
        const UP: u32 = 0xff52;
        const RIGHT: u32 = 0xff53;
        const DOWN: u32 = 0xff54;
        const PAGE_UP: u32 = 0xff55;
        const PAGE_DOWN: u32 = 0xff56;
        if let Some(focus) = self.menu_focus {
            match key {
                ESCAPE => self.menu_focus = None,
                UP | DOWN | LEFT | RIGHT => self.menu_focus = Some(focus.other()),
                RETURN | SPACE => self.activate(CalendarAction::Choose(focus)),
                _ => return PopupEventResult::Ignored,
            }
        } else {
            let action = match key {
                RETURN | SPACE => CalendarAction::Heading,
                ESCAPE if self.expanded => CalendarAction::Collapse,
                PAGE_UP => CalendarAction::Previous,
                PAGE_DOWN => CalendarAction::Next,
                HOME => CalendarAction::Select(self.today),
                LEFT | RIGHT | UP | DOWN if self.expanded => {
                    let step = match key {
                        LEFT => -1,
                        RIGHT => 1,
                        UP => -(self.period.cols() as i32),
                        _ => self.period.cols() as i32,
                    };
                    let Some(date) = self.view.move_days(self.selected, step) else {
                        return PopupEventResult::Ignored;
                    };
                    CalendarAction::Select(date)
                }
                _ => return PopupEventResult::Ignored,
            };
            self.activate(action);
        }
        PopupEventResult::Handled
    }

    fn paint_header(&self, canvas: &mut Pixmap, theme: &ThemeContext, l: CalendarLayout) {
        let fg = theme.colors.foreground;
        let font = &theme.fonts.family;
        let size = if self.spacious { 14. } else { 12. };
        let title = "Calendar";
        let title_width = render_utils::measure_text_line(title, font, size);
        render_utils::draw_text(canvas, title, l.heading, font, size, CYAN);
        if self.spacious {
            for (rect, action, direction) in [
                (l.previous, CalendarAction::Previous, -1.),
                (l.next, CalendarAction::Next, 1.),
            ] {
                if self.hover == Some(action) {
                    render_utils::fill_rounded_rect(
                        canvas,
                        rect.inset(6., 0., 6., 0.),
                        EMPHASIS,
                        4.,
                    );
                }
                draw_chevron(canvas, rect.center(), direction, 0., fg);
            }
            if self.hover == Some(CalendarAction::Heading) {
                render_utils::fill_rect(
                    canvas,
                    Rect::new(l.heading.x, l.heading.y + HEADER - 6., title_width, 1.),
                    CYAN,
                );
            }
        }
        render_utils::draw_text_centered_bold(
            canvas,
            self.period.title(),
            l.period,
            font,
            size,
            fg,
        );
        let year = self.period.year_label();
        let year_width = render_utils::measure_text_line(&year, font, 12.)
            .ceil()
            .min(l.year.width);
        render_utils::draw_text(
            canvas,
            &year,
            Rect::new(
                l.year.x + l.year.width - year_width,
                l.year.y,
                year_width,
                l.year.height,
            ),
            font,
            12.,
            fg,
        );
    }

    fn paint_grid(&self, canvas: &mut Pixmap, theme: &ThemeContext, l: CalendarLayout) {
        let fg = theme.colors.foreground;
        let font = &theme.fonts.family;
        let dim = render_utils::dim_color(fg, 0.72);
        let cols = self.period.cols();
        let rows = self.cells.len() / cols;
        let today_column = (self.view.period(self.today) == self.period)
            .then(|| self.period.weekday_column(self.today, self.first_day))
            .flatten();
        let weekdays = self
            .period
            .weekday_labels(self.first_day, self.weekday_labels == WeekdayLabels::Single);
        for (column, label) in weekdays.iter().enumerate() {
            let rect = l.weekday_cell(column);
            if today_column == Some(column) {
                render_utils::draw_text_centered_bold(canvas, label, rect, font, 12., CYAN);
            } else {
                render_utils::draw_text_centered(canvas, label, rect, font, 12., dim);
            }
        }
        for row in 0..=rows {
            let y = l.grid.y + WEEKDAY_HEADER + row as f32 * l.cell_height;
            render_utils::fill_rect(
                canvas,
                Rect::new(l.grid.x, y.round(), l.grid.width, 1.),
                GRID,
            );
        }
        for column in if l.week_number_width > 0. { 0 } else { 1 }..cols {
            let x = l.weekday_cell(column).x.round();
            render_utils::fill_rect(canvas, Rect::new(x, l.grid.y, 1., l.grid.height), GRID);
        }
        if l.week_number_width > 0. {
            let week_rect = |row: Rect| Rect::new(l.grid.x, row.y, l.week_number_width, row.height);
            render_utils::draw_text_centered(
                canvas,
                "Wk",
                week_rect(l.weekday_cell(0)),
                font,
                10.,
                dim,
            );
            for (row, week) in self.cells.chunks(cols).enumerate() {
                // Pick the ISO week with the majority of days when Sunday is first.
                let anchor = week.iter().enumerate().find_map(|(column, date)| {
                    date.and_then(|d| {
                        d.checked_add_signed(chrono::TimeDelta::days(3 - column as i64))
                    })
                });
                if let Some(anchor) = anchor {
                    render_utils::draw_text_centered(
                        canvas,
                        &anchor.iso_week().week().to_string(),
                        week_rect(l.day_cell(0, row)),
                        font,
                        10.,
                        dim,
                    );
                }
            }
        }
        for (index, date) in self.cells.iter().enumerate() {
            let Some(date) = *date else {
                continue;
            };
            let cell = l.day_cell(index % cols, index / cols);
            let day = match self.view {
                View::Gregorian => date.day(),
                View::Discordian => DiscordianDate::from_gregorian(date).position().1,
            };
            self.paint_day(canvas, theme, cell, date, &day.to_string());
        }
        if let Some(date) = self.period.intercalary() {
            self.paint_day(
                canvas,
                theme,
                l.tib.inset(4., 0., 0., 0.),
                date,
                "St. Tib's Day",
            );
        }
    }

    fn paint_day(
        &self,
        canvas: &mut Pixmap,
        theme: &ThemeContext,
        cell: Rect,
        date: NaiveDate,
        label: &str,
    ) {
        let today = date == self.today;
        let selected = date == self.selected && self.expanded;
        let holy = DiscordianDate::from_gregorian(date).holiday().is_some();
        let federal = self.federal_on(date).is_some();
        let inset = cell.inset(2., 3., 2., 3.);
        if today || selected || self.hover == Some(CalendarAction::Select(date)) {
            render_utils::fill_rounded_rect(canvas, inset, EMPHASIS, 4.);
        }
        if holy || selected {
            let color = if holy { CYAN } else { [137, 181, 207, 188] };
            render_utils::stroke_rounded_rect(canvas, inset, color, 4., 1.);
        }
        if federal {
            render_utils::fill_circle(
                canvas,
                Point::new(cell.x + cell.width - 8., cell.center().y),
                2.,
                CYAN,
            );
        }
        let font = &theme.fonts.family;
        if today {
            render_utils::draw_text_centered_bold(canvas, label, cell, font, 13., CYAN);
        } else {
            render_utils::draw_text_centered(
                canvas,
                label,
                cell,
                font,
                13.,
                theme.colors.foreground,
            );
        }
    }

    fn paint_details(&self, canvas: &mut Pixmap, theme: &ThemeContext, l: CalendarLayout) {
        let fg = theme.colors.foreground;
        let font = &theme.fonts.family;
        let box_ = l.details;
        render_utils::fill_rounded_rect(canvas, box_, DETAIL_BG, 5.);
        let color = if self.hover == Some(CalendarAction::Collapse) {
            CYAN
        } else {
            fg
        };
        draw_chevron(canvas, l.collapse().center(), 0., -1., color);
        for (index, (tone, label)) in self.details().into_iter().enumerate() {
            let (inset, size, color) = match tone {
                DetailTone::Date => (47., 13., fg),
                DetailTone::Federal | DetailTone::Discordian => (20., 12., CYAN),
                DetailTone::Note => (20., 11., render_utils::dim_color(fg, 0.72)),
            };
            let y = if index == 0 {
                3.
            } else {
                6. + index as f32 * EXTRA_DETAIL_LINE
            };
            let available = box_.width - inset;
            if available > 0. {
                let rect = Rect::new(box_.x + 10., box_.y + y, available, 25.);
                render_utils::draw_text_ellipsis(canvas, &label, rect, font, size, color);
            }
        }
    }

    fn paint_menu(&self, canvas: &mut Pixmap, theme: &ThemeContext, l: CalendarLayout) {
        let Some(focus) = self.menu_focus else {
            return;
        };
        let fg = theme.colors.foreground;
        let font = &theme.fonts.family;
        render_utils::fill_rounded_rect(canvas, l.menu, MENU_BG, 5.);
        render_utils::stroke_rounded_rect(canvas, l.menu.inset(0.5, 0.5, 0.5, 0.5), GRID, 5., 1.);
        for (index, view) in [View::Gregorian, View::Discordian].into_iter().enumerate() {
            let row = l.menu_row(index);
            if self.hover == Some(CalendarAction::Choose(view)) || focus == view {
                render_utils::fill_rounded_rect(canvas, row, EMPHASIS, 4.);
            }
            let label = Rect::new(row.x + 10., row.y, (row.width - 30.).max(0.), row.height);
            let active = self.view == view;
            render_utils::draw_text(
                canvas,
                view.name(),
                label,
                font,
                13.,
                if active { CYAN } else { fg },
            );
            if active {
                render_utils::fill_circle(
                    canvas,
                    Point::new(row.x + row.width - 14., row.center().y),
                    2.,
                    CYAN,
                );
            }
        }
    }

    fn set_today(&mut self, date: NaiveDate) -> bool {
        if self.today == date {
            return false;
        }
        if self.selected == self.today {
            self.select(date);
        }
        self.today = date;
        true
    }
}

fn draw_chevron(canvas: &mut Pixmap, center: Point, dx: f32, dy: f32, color: [u8; 4]) {
    let tip = Point::new(center.x + 2. * dx, center.y + 2. * dy);
    for side in [-1., 1.] {
        let tail = Point::new(
            center.x - 2. * dx + 3. * side * dy,
            center.y - 2. * dy + 3. * side * dx,
        );
        render_utils::draw_line(canvas, tail, tip, color, 1.25);
    }
}

impl PopupContent for CalendarPopup {
    fn desired_size(&self, _theme: &ThemeContext) -> Size {
        let width = if self.spacious { 376. } else { 266. };
        let l = self.layout(Rect::new(0., 0., width, 0.));
        let bottom = if self.expanded {
            l.details.y + l.details.height
        } else {
            l.tib.y + l.tib.height
        };
        Size::new(width, bottom + INSET)
    }

    fn render(&self, canvas: &mut Pixmap, theme: &ThemeContext, bounds: Rect) {
        let l = self.layout(bounds);
        self.paint_header(canvas, theme, l);
        self.paint_grid(canvas, theme, l);
        if self.expanded {
            self.paint_details(canvas, theme, l);
        }
        self.paint_menu(canvas, theme, l);
    }

    fn handle_event(&mut self, event: &InputEvent, bounds: Rect) -> PopupEventResult {
        if !self.spacious {
            return PopupEventResult::Ignored;
        }
        match *event {
            InputEvent::MouseRelease {
                x,
                y,
                button: MouseButton::Left,
            } => {
                if let Some(action) = self.hit(Point::new(x, y), self.layout(bounds)) {
                    self.activate(action);
                } else if self.menu_focus.take().is_some() {
                    self.hover = None;
                } else {
                    return PopupEventResult::Ignored;
                }
                PopupEventResult::Handled
            }
            InputEvent::MouseMove { x, y } => {
                let next = self.hit(Point::new(x, y), self.layout(bounds));
                if self.hover == next {
                    return PopupEventResult::Ignored;
                }
                self.hover = next;
                PopupEventResult::Handled
            }
            InputEvent::KeyPress { key, modifiers: 0 } => self.keyboard(key),
            _ => PopupEventResult::Ignored,
        }
    }

    fn pointer_left(&mut self) -> bool {
        self.hover.take().is_some()
    }

    fn update(&mut self) -> bool {
        self.set_today(Local::now().date_naive())
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    fn date(y: i32, m: u32, d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, d).unwrap()
    }

    #[test]
    fn time_details_date_rolls_over_at_midnight_and_preserves_overrides() {
        use chrono::TimeZone as _;
        let first = Local
            .with_ymd_and_hms(2026, 12, 8, 23, 59, 0)
            .single()
            .unwrap();
        let next = first + chrono::Duration::minutes(1);
        let hypr_state = Default::default();
        let task = |now| UpdateContext {
            now,
            hypr_state: &hypr_state,
            output_name: "fixture",
        };
        let mut module = CalendarModule::new_time_details(CalendarConfig::default());
        assert!(module.update(&task(first)));
        assert_eq!(module.display_text, "2026-12-08");
        assert!(!module.update(&task(first + chrono::Duration::seconds(1))));
        assert!(module.update(&task(next)));
        assert_eq!(module.display_text, "2026-12-09");
        let explicit = CalendarConfig {
            date_format: Some("%d.%m.%Y".into()),
            ..Default::default()
        };
        let mut module = CalendarModule::new_time_details(explicit);
        assert!(module.update(&task(first)));
        assert_eq!(module.display_text, "08.12.2026");
    }

    fn bounds() -> Rect {
        Rect::new(0., 0., 376., 550.)
    }

    fn activate_at(popup: &mut CalendarPopup, point: Point) -> PopupEventResult {
        popup.handle_event(
            &InputEvent::MouseRelease {
                x: point.x,
                y: point.y,
                button: MouseButton::Left,
            },
            bounds(),
        )
    }

    fn cell_for(popup: &CalendarPopup, date: NaiveDate) -> Rect {
        let i = popup
            .cells
            .iter()
            .position(|value| *value == Some(date))
            .unwrap();
        let cols = popup.period.cols();
        popup.layout(bounds()).day_cell(i % cols, i / cols)
    }

    #[test]
    fn calendar_compact_header_grid_expansion_and_persistent_config_boundary() {
        let cfg: CalendarConfig =
            toml::from_str("weekday_labels = 'single'\nfirst_day='sunday'").unwrap();
        assert_eq!(cfg.weekday_labels, WeekdayLabels::Single);
        assert_eq!(
            CalendarConfig::default().weekday_labels,
            WeekdayLabels::Short
        );
        let mut popup = CalendarPopup::for_date(&cfg, true, false, date(2026, 7, 1));
        let initial = popup.layout(bounds());
        assert_eq!(initial.period.center().x, bounds().center().x);
        assert_eq!(initial.year.x + initial.year.width, bounds().width - INSET);
        assert_eq!(popup.first_day, Weekday::Sun);
        assert_eq!(initial.grid.y, HEADER);
        let july3 = cell_for(&popup, date(2026, 7, 3));
        assert!(matches!(
            activate_at(&mut popup, july3.center()),
            PopupEventResult::Handled
        ));
        assert!(popup.expanded);
        assert_eq!(
            popup.details(),
            [
                (DetailTone::Date, "Friday, July 3, 2026".into()),
                (DetailTone::Federal, "Independence Day (observed)".into()),
                (DetailTone::Note, "Holiday falls on Sat, Jul 4, 2026".into()),
            ]
        );
        let heading = initial.heading.center();
        let before_menu = popup.layout(bounds());
        assert!(matches!(
            activate_at(&mut popup, heading),
            PopupEventResult::Handled
        ));
        assert_eq!(popup.menu_focus, Some(View::Gregorian));
        let menu = popup.layout(bounds());
        assert_eq!(menu.grid.y, before_menu.grid.y);
        assert_eq!(menu.grid.height, before_menu.grid.height);
        assert_eq!(menu.details.y, before_menu.details.y);
        assert_eq!(menu.details.height, before_menu.details.height);
        let row = menu.menu_row(1).center();
        assert!(matches!(
            activate_at(&mut popup, row),
            PopupEventResult::Handled
        ));
        assert_eq!(popup.view, View::Discordian);
        assert_eq!(popup.selected, date(2026, 7, 3));
        assert_eq!(popup.period.cols(), 5);
        assert!(popup.menu_focus.is_none());
        assert_eq!(popup.weekday_labels, WeekdayLabels::Single);
        let collapse = popup.layout(bounds()).collapse().center();
        assert!(matches!(
            activate_at(&mut popup, collapse),
            PopupEventResult::Handled
        ));
        assert!(!popup.expanded);
        assert!(matches!(
            activate_at(&mut popup, heading),
            PopupEventResult::Handled
        ));
        assert!(popup.expanded);
        assert!(popup.menu_focus.is_none());
        assert!(matches!(cfg.system, CalendarSystem::Gregorian));
    }

    #[test]
    fn mode_menu_dismissal_does_not_click_the_day_underneath() {
        let today = date(2026, 7, 1);
        let mut popup = CalendarPopup::for_date(&CalendarConfig::default(), true, true, today);
        let layout = popup.layout(bounds());
        let heading = layout.heading.center();
        let target = date(2026, 7, 3);
        let day = cell_for(&popup, target).center();
        assert!(!layout.menu.contains(day));
        assert!(matches!(
            activate_at(&mut popup, heading),
            PopupEventResult::Handled
        ));
        assert!(popup.menu_focus.is_some());
        assert!(matches!(
            activate_at(&mut popup, day),
            PopupEventResult::Handled
        ));
        assert!(popup.menu_focus.is_none());
        assert_eq!(popup.selected, today);
        assert!(matches!(
            activate_at(&mut popup, day),
            PopupEventResult::Handled
        ));
        assert_eq!(popup.selected, target);
    }

    #[test]
    fn keyboard_navigation_and_st_tib_keep_today_separate_from_selection() {
        let cfg = CalendarConfig {
            system: CalendarSystem::Discordian,
            ..CalendarConfig::default()
        };
        let mut popup = CalendarPopup::for_date(&cfg, true, true, date(2024, 2, 28));
        let layout = popup.layout(bounds());
        assert!(matches!(
            activate_at(&mut popup, layout.tib.center()),
            PopupEventResult::Handled
        ));
        assert_eq!(popup.selected, date(2024, 2, 29));
        assert!(popup.details()[0].1.starts_with("St. Tib's Day"));
        assert!(popup.details()[1].1.contains("between Chaos 59 and 60"));
        assert!(matches!(popup.keyboard(0xff53), PopupEventResult::Handled));
        assert_eq!(popup.selected, date(2024, 3, 1));
        assert!(popup.set_today(date(2024, 2, 29)));
        assert_eq!(popup.selected, date(2024, 3, 1));
        assert!(matches!(popup.keyboard(0xff50), PopupEventResult::Handled));
        assert_eq!(popup.selected, popup.today);
        assert!(popup.set_today(date(2024, 3, 1)));
        assert_eq!(popup.selected, popup.today);
        assert!(matches!(popup.keyboard(0xff0d), PopupEventResult::Handled));
        assert_eq!(popup.menu_focus, Some(View::Discordian));
        assert!(matches!(popup.keyboard(0xff52), PopupEventResult::Handled));
        assert_eq!(popup.menu_focus, Some(View::Gregorian));
        assert!(matches!(popup.keyboard(0xff0d), PopupEventResult::Handled));
        assert_eq!(popup.view, View::Gregorian);
        assert!(matches!(popup.keyboard(0xff56), PopupEventResult::Handled));
        assert_eq!(popup.selected, date(2024, 4, 1));
    }

    #[test]
    fn a_gregorian_day_can_be_selected_without_activating_a_nearby_grid_cell() {
        let mut popup =
            CalendarPopup::for_date(&CalendarConfig::default(), true, false, date(2026, 12, 8));
        let layout = popup.layout(bounds());
        // December 2026 starts on Tuesday. Leading and trailing blanks are inert.
        assert!(matches!(
            activate_at(&mut popup, layout.day_cell(0, 0).center()),
            PopupEventResult::Ignored
        ));
        assert!(matches!(
            activate_at(&mut popup, layout.weekday_cell(1).center()),
            PopupEventResult::Ignored
        ));
        let prev = layout.previous.center();
        assert!(matches!(
            activate_at(&mut popup, prev),
            PopupEventResult::Handled
        ));
        assert_eq!(popup.selected, date(2026, 11, 8));
        assert!(!popup.expanded);
        let nov26 = cell_for(&popup, date(2026, 11, 26));
        assert!(matches!(
            activate_at(&mut popup, nov26.center()),
            PopupEventResult::Handled
        ));
        assert_eq!(popup.details()[1].1, "Thanksgiving Day");
        assert!(popup.expanded);
    }

    #[test]
    fn both_views_report_coincident_holidays_and_observation_dates() {
        let mut popup =
            CalendarPopup::for_date(&CalendarConfig::default(), true, true, date(2024, 2, 19));
        for view in [View::Gregorian, View::Discordian] {
            popup.activate(CalendarAction::Choose(view));
            let details = popup.details();
            assert_eq!(details[1], (DetailTone::Discordian, "Chaoflux".into()));
            assert_eq!(
                details[2],
                (DetailTone::Federal, "Washington's Birthday".into())
            );
            if view == View::Discordian {
                assert_eq!(
                    details[3],
                    (DetailTone::Note, "Monday, February 19, 2024".into())
                );
                assert_eq!(
                    popup.layout(bounds()).details.height,
                    DETAIL_HEIGHT + EXTRA_DETAIL_LINE
                );
            }
            popup.select(date(2027, 12, 31));
            let details = popup.details();
            assert_eq!(
                details[1],
                (DetailTone::Federal, "New Year's Day (observed)".into())
            );
            assert_eq!(
                details[2],
                (DetailTone::Note, "Holiday falls on Sat, Jan 1, 2028".into())
            );
            popup.select(date(2028, 1, 1));
            assert_eq!(
                popup.details()[2],
                (
                    DetailTone::Note,
                    "Federally observed Fri, Dec 31, 2027".into()
                )
            );
            popup.select(date(2024, 2, 19));
        }
        popup.activate(CalendarAction::Choose(View::Gregorian));
        popup.select(date(2024, 2, 29));
        assert_eq!(
            popup.details()[1],
            (DetailTone::Discordian, "St. Tib's Day".into())
        );
    }

    // ── Module behaviour ──────────────────────────────────────────────────────

    #[test]
    fn update_returns_true_on_date_change() {
        let mut m = CalendarModule::new(CalendarConfig::default());
        let state = hyprdeck_core::HyprState::default();
        let t1 = chrono::TimeZone::with_ymd_and_hms(&chrono::Local, 2024, 3, 1, 0, 0, 0).unwrap();
        let t2 = chrono::TimeZone::with_ymd_and_hms(&chrono::Local, 2024, 3, 2, 0, 0, 0).unwrap();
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
        assert!(m.update(&ctx1), "first update should return true");
        assert!(!m.update(&ctx1), "same day should return false");
        assert!(m.update(&ctx2), "next day should return true");
    }

    #[test]
    fn handle_event_ignored() {
        let mut m = CalendarModule::new(CalendarConfig::default());
        let r = m.handle_event(
            &InputEvent::MousePress {
                x: 0.0,
                y: 0.0,
                button: hyprdeck_core::MouseButton::Left,
            },
            Rect::new(0.0, 0.0, 100.0, 32.0),
        );
        assert!(matches!(r, EventResult::Ignored));
    }
}

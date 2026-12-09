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

mod holiday_icons;
mod model;
use holiday_icons::{DISCORDIAN_YELLOW, HolidayIcon};
use model::{DiscordianDate, FederalHoliday, MAX_YEAR, MIN_YEAR, Period, View, to_discordian};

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

    fn panel_font<'a>(&self, theme: &'a ThemeContext) -> (&'a str, f32) {
        if self.fill_popup_width {
            render_utils::top_bar_readout_font(theme)
        } else {
            (
                theme
                    .fonts
                    .bold_family
                    .as_deref()
                    .unwrap_or(&theme.fonts.family),
                render_utils::effective_font_size(theme.icon_slot_size, theme.fonts.size),
            )
        }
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
        let (font, font_size) = self.panel_font(theme);
        let h = if self.fill_popup_width {
            theme.icon_slot_size
        } else {
            (font_size * 1.2).ceil() + theme.padding.top + theme.padding.bottom
        };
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
        let (font, font_size) = self.panel_font(theme);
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

const HEADER: f32 = 36.;
const WEEKDAY_HEADER: f32 = 26.;
const MENU_ROW: f32 = 28.;
const MENU_HEIGHT: f32 = 2. * MENU_ROW + 4.;
const YEAR_ROWS: i32 = 5;
const YEAR_ROW: f32 = 24.;
const YEAR_ENTRY: f32 = 30.;
const YEAR_HEIGHT: f32 = YEAR_ENTRY + YEAR_ROWS as f32 * YEAR_ROW + 4.;
const TIB_ROW: f32 = 28.;
const DETAIL_GAP: f32 = 8.;
const DETAIL_HEIGHT: f32 = 76.;
const EXTRA_DETAIL_LINE: f32 = 20.;
const INSET: f32 = 6.;

pub struct CalendarPopup {
    group: Option<std::sync::Arc<crate::time_details::GroupObserver>>,
    today: NaiveDate,
    selected: NaiveDate,
    follow_today: bool,
    view: View,
    period: Period,
    cells: Vec<Option<NaiveDate>>,
    federal: Vec<FederalHoliday>,
    expanded: bool,
    picker: Option<Picker>,
    hover: Option<CalendarAction>,
    spacious: bool,
    first_day: Weekday,
    show_week_numbers: bool,
    weekday_labels: WeekdayLabels,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum CalendarAction {
    Heading,
    PeriodHeading,
    YearHeading,
    Previous,
    Next,
    Select(NaiveDate),
    FollowToday,
    Collapse,
    Choose(View),
    ChoosePeriod(usize),
    ChooseYear(i32),
    YearEntry,
}

#[derive(Debug, Eq, PartialEq)]
enum Picker {
    Mode(View),
    Period(usize),
    Year(YearPicker),
}

#[derive(Debug, Eq, PartialEq)]
struct YearPicker {
    first: i32,
    focus: i32,
    digits: String,
    invalid: bool,
}

impl YearPicker {
    fn new(year: i32) -> Self {
        Self {
            first: (year - YEAR_ROWS / 2).clamp(MIN_YEAR, MAX_YEAR - YEAR_ROWS + 1),
            focus: year,
            digits: String::new(),
            invalid: false,
        }
    }

    fn browse(&mut self, offset: i32) {
        self.focus = self.focus.saturating_add(offset).clamp(MIN_YEAR, MAX_YEAR);
        self.first = self.first.clamp(self.focus - YEAR_ROWS + 1, self.focus);
        self.digits.clear();
        self.invalid = false;
    }

    fn scroll(&mut self, offset: i32) {
        let next = (self.first + offset).clamp(MIN_YEAR, MAX_YEAR - YEAR_ROWS + 1);
        self.browse(offset);
        self.first = next;
    }

    fn digit(&mut self, digit: u8) {
        self.digits.push(char::from(b'0' + digit));
        self.invalid = false;
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum DetailTone {
    Date,
    Federal,
    Observance,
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
        self.menu_cell(index, 1, 0., MENU_ROW)
    }

    fn menu_cell(self, index: usize, columns: usize, top: f32, height: f32) -> Rect {
        let width = (self.menu.width - 4.).max(0.) / columns as f32;
        Rect::new(
            self.menu.x + 2. + (index % columns) as f32 * width,
            self.menu.y + 2. + top + (index / columns) as f32 * height,
            width,
            height,
        )
    }

    fn year_entry(self) -> Rect {
        self.menu_cell(0, 1, 0., YEAR_ENTRY)
    }

    fn year_row(self, index: usize) -> Rect {
        self.menu_cell(index, 1, YEAR_ENTRY, YEAR_ROW)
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
            group: crate::time_details::drawer_observer(),
            today,
            selected: today,
            follow_today: true,
            view,
            period,
            cells: period.grid(first_day),
            federal: period.holidays(),
            expanded,
            picker: None,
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

    fn browse_to(&mut self, date: NaiveDate) {
        self.follow_today = false;
        self.select(date);
    }

    fn cell_height(&self) -> f32 {
        match (self.view, self.spacious) {
            (View::Gregorian, true) => 34.,
            (View::Gregorian, false) => 22.,
            (View::Discordian, true) => 20.,
            (View::Discordian, false) => 18.,
        }
    }

    fn card_focus(&self) -> crate::time_details::CalendarFocus {
        self.group
            .as_ref()
            .map(|g| g.focus.calendar)
            .unwrap_or_default()
    }

    fn layout(&self, bounds: Rect) -> CalendarLayout {
        use crate::time_details::CalendarFocus;
        let controls_y = bounds.y
            + if self.card_focus() != CalendarFocus::Year {
                24.
            } else {
                0.
            };
        let left = bounds.x + INSET;
        let right = bounds.x + bounds.width - INSET;
        let width = (right - left).max(0.);
        let arrow = 24.;
        let center = bounds.x + bounds.width / 2.;
        // Leave space for Calendar and YOLD 00000 even in a narrow popup.
        let half_period = ((bounds.width / 2.) - 103.).clamp(24., 68.);
        let period = Rect::new(center - half_period, controls_y, 2. * half_period, HEADER);
        let previous = Rect::new(period.x - arrow, controls_y, arrow, HEADER);
        let next = Rect::new(center + half_period, controls_y, arrow, HEADER);
        // All pickers share the calendar canvas; none contribute to card height.
        let (menu_x, menu_width, menu_height) = match self.picker {
            Some(Picker::Period(_)) => {
                let columns = self.period_picker_columns();
                let w = if columns == 3 {
                    312.0_f32.min(width)
                } else {
                    172.0_f32.min(width)
                };
                let rows = self.view.periods().len().div_ceil(columns);
                (center - w / 2., w, rows as f32 * MENU_ROW + 4.)
            }
            Some(Picker::Year(_)) => {
                let w = 180.0_f32.min(width);
                (right - w, w, YEAR_HEIGHT)
            }
            _ => (left, 172.0_f32.min(width), MENU_HEIGHT),
        };
        let menu = Rect::new(menu_x, controls_y + HEADER, menu_width, menu_height);
        let rows = self.cells.len() / self.period.cols();
        let cell_height = self.cell_height();
        let grid_height = WEEKDAY_HEADER + rows as f32 * cell_height;
        let grid = Rect::new(left, controls_y + HEADER, width, grid_height);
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
            heading: Rect::new(
                left,
                bounds.y,
                (previous.x - left).max(0.),
                if controls_y == bounds.y { HEADER } else { 24. },
            ),
            previous,
            next,
            year: Rect::new(
                next.x + next.width,
                controls_y,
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
        use DetailTone::{Date, Discordian, Federal, Note, Observance};

        let date = self.selected;
        let dd = DiscordianDate::from_gregorian(date);
        let federal = self.federal_on(date);
        let holy_day = dd.holiday();
        let civil = model::civil_observance(date);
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
        if let Some((name, _)) = civil {
            lines.push((Observance, name.to_owned()));
            lines.push((
                Note,
                "Civil observance, not a U.S. federal holiday".to_owned(),
            ));
        }
        if federal.is_none() && holy_day.is_none() && civil.is_none() {
            lines.push((Note, "No U.S. federal or Discordian holiday".to_owned()));
        }
        if self.view == View::Discordian {
            lines.push((Note, gregorian));
        } else if dd == DiscordianDate::StTib {
            lines.push((Note, "Leap day between Chaos 59 and 60".to_owned()));
        }
        lines
    }

    fn period_picker_columns(&self) -> usize {
        if self.view == View::Gregorian { 3 } else { 1 }
    }

    fn hit(&self, point: Point, layout: CalendarLayout) -> Option<CalendarAction> {
        if !self.spacious {
            return None;
        }
        if layout.heading.contains(point) {
            return Some(CalendarAction::Heading);
        }
        if layout.period.contains(point) {
            return Some(CalendarAction::PeriodHeading);
        }
        if layout.year.contains(point) {
            return Some(CalendarAction::YearHeading);
        }
        if let Some(picker) = &self.picker {
            return match picker {
                Picker::Mode(_) => [View::Gregorian, View::Discordian]
                    .into_iter()
                    .enumerate()
                    .find(|(i, _)| layout.menu_row(*i).contains(point))
                    .map(|(_, view)| CalendarAction::Choose(view)),
                Picker::Period(_) => (0..self.view.periods().len())
                    .find(|index| {
                        layout
                            .menu_cell(*index, self.period_picker_columns(), 0., MENU_ROW)
                            .contains(point)
                    })
                    .map(CalendarAction::ChoosePeriod),
                Picker::Year(year) => {
                    if layout.year_entry().contains(point) {
                        Some(CalendarAction::YearEntry)
                    } else {
                        (0..YEAR_ROWS)
                            .find(|i| layout.year_row(*i as usize).contains(point))
                            .map(|i| CalendarAction::ChooseYear(year.first + i))
                    }
                }
            };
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
            CalendarAction::Heading if !self.expanded => {
                self.picker = None;
                self.expanded = true;
            }
            CalendarAction::Heading => {
                self.picker = (!matches!(self.picker, Some(Picker::Mode(_))))
                    .then_some(Picker::Mode(self.view));
            }
            CalendarAction::PeriodHeading => {
                self.picker = (!matches!(self.picker, Some(Picker::Period(_))))
                    .then_some(Picker::Period(self.period.index()));
            }
            CalendarAction::YearHeading => {
                self.picker = (!matches!(self.picker, Some(Picker::Year(_))))
                    .then(|| Picker::Year(YearPicker::new(self.period.year())));
            }
            CalendarAction::Previous | CalendarAction::Next => {
                if let Some(date) = self
                    .view
                    .jump(self.selected, action == CalendarAction::Next)
                {
                    self.browse_to(date);
                }
            }
            CalendarAction::Select(date) => self.browse_to(date),
            CalendarAction::FollowToday => {
                self.follow_today = true;
                self.select(self.today);
            }
            CalendarAction::Collapse => {
                self.expanded = false;
                self.picker = None;
            }
            CalendarAction::Choose(view) => {
                self.view = view;
                self.picker = None;
                self.select(self.selected);
            }
            CalendarAction::ChoosePeriod(index) => {
                if let Some(date) = self.view.choose_period(self.selected, index) {
                    self.picker = None;
                    self.browse_to(date);
                }
            }
            CalendarAction::ChooseYear(year) => {
                if let Some(date) = self.view.choose_year(self.selected, year) {
                    self.picker = None;
                    self.browse_to(date);
                }
            }
            CalendarAction::YearEntry => {}
        }
    }

    fn keyboard(&mut self, key: u32, modifiers: u32) -> PopupEventResult {
        const ESCAPE: u32 = 0xff1b;
        const RETURN: u32 = 0xff0d;
        const KP_ENTER: u32 = 0xff8d;
        const SPACE: u32 = 0x20;
        const HOME: u32 = 0xff50;
        const END: u32 = 0xff57;
        const LEFT: u32 = 0xff51;
        const UP: u32 = 0xff52;
        const RIGHT: u32 = 0xff53;
        const DOWN: u32 = 0xff54;
        const PAGE_UP: u32 = 0xff55;
        const PAGE_DOWN: u32 = 0xff56;
        const BACKSPACE: u32 = 0xff08;
        const DELETE: u32 = 0xffff;

        use hyprdeck_core::module::keymod;
        let enter = matches!(key, RETURN | KP_ENTER | SPACE);
        let ctrl_a = modifiers == keymod::CTRL && matches!(key, 0x41 | 0x61);
        if modifiers != 0 && !ctrl_a {
            return PopupEventResult::Ignored;
        }
        let period_columns = self.period_picker_columns() as i32;
        let period_count = self.view.periods().len() as i32;
        if self.picker.is_some() && key == ESCAPE {
            self.picker = None;
            self.hover = None;
            return PopupEventResult::Handled;
        }
        let action = match self.picker.as_mut() {
            Some(Picker::Mode(focus)) => match key {
                UP | DOWN | LEFT | RIGHT => {
                    *focus = focus.other();
                    None
                }
                _ if enter => Some(CalendarAction::Choose(*focus)),
                _ => return PopupEventResult::Ignored,
            },
            Some(Picker::Period(focus)) => {
                if enter {
                    Some(CalendarAction::ChoosePeriod(*focus))
                } else {
                    let offset = match key {
                        LEFT => -1,
                        RIGHT => 1,
                        UP => -period_columns,
                        DOWN => period_columns,
                        _ => return PopupEventResult::Ignored,
                    };
                    *focus = (*focus as i32 + offset).rem_euclid(period_count) as usize;
                    None
                }
            }
            Some(Picker::Year(year)) => match key {
                0x30..=0x39 => {
                    year.digit((key - 0x30) as u8);
                    None
                }
                0xffb0..=0xffb9 => {
                    year.digit((key - 0xffb0) as u8);
                    None
                }
                BACKSPACE => {
                    year.digits.pop();
                    year.invalid = false;
                    None
                }
                DELETE => {
                    year.digits.clear();
                    year.invalid = false;
                    None
                }
                _ if ctrl_a => {
                    year.digits.clear();
                    year.invalid = false;
                    None
                }
                UP | DOWN | PAGE_UP | PAGE_DOWN | HOME | END => {
                    let offset = match key {
                        UP => -1,
                        DOWN => 1,
                        PAGE_UP => -YEAR_ROWS,
                        PAGE_DOWN => YEAR_ROWS,
                        HOME => MIN_YEAR - year.focus,
                        END => MAX_YEAR - year.focus,
                        _ => unreachable!(),
                    };
                    year.browse(offset);
                    None
                }
                _ if enter => {
                    if year.digits.is_empty() {
                        Some(CalendarAction::ChooseYear(year.focus))
                    } else if let Some(exact) = self.view.parse_year(&year.digits) {
                        Some(CalendarAction::ChooseYear(exact))
                    } else {
                        year.invalid = true;
                        None
                    }
                }
                _ => return PopupEventResult::Ignored,
            },
            None if modifiers != 0 => return PopupEventResult::Ignored,
            None => Some(match key {
                _ if enter => CalendarAction::Heading,
                0x6d => CalendarAction::PeriodHeading, // m
                0x79 => CalendarAction::YearHeading,   // y
                ESCAPE if self.expanded => CalendarAction::Collapse,
                PAGE_UP => CalendarAction::Previous,
                PAGE_DOWN => CalendarAction::Next,
                HOME => CalendarAction::FollowToday,
                LEFT | RIGHT | UP | DOWN if self.expanded || matches!(key, LEFT | RIGHT) => {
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
            }),
        };
        if let Some(action) = action {
            self.activate(action);
        } else {
            self.hover = None;
        }
        PopupEventResult::Handled
    }

    fn focus_date_label(&self, date: NaiveDate) -> String {
        match self.view {
            View::Gregorian => date.format("%a, %b %-d").to_string(),
            View::Discordian => match DiscordianDate::from_gregorian(date) {
                DiscordianDate::Regular { season, day } => {
                    format!("{} {day}", model::SEASONS[season])
                }
                DiscordianDate::StTib => "St. Tib's Day".into(),
            },
        }
    }

    fn paint_header(&self, canvas: &mut Pixmap, theme: &ThemeContext, l: CalendarLayout) {
        let fg = theme.colors.drawer.foreground;
        let font = &theme.fonts.family;
        let size = if self.spacious { 14. } else { 12. };
        let title = "Calendar";
        let title_width = render_utils::measure_text_line(title, font, size);
        render_utils::draw_text(
            canvas,
            title,
            l.heading,
            font,
            size,
            theme.colors.drawer.accent,
        );
        use crate::time_details::{CalendarFocus, draw_focus};
        let focus = match self.card_focus() {
            CalendarFocus::Today => Some(self.focus_date_label(self.today)),
            CalendarFocus::Selected => Some(self.focus_date_label(self.selected)),
            _ => None,
        };
        if let Some(focus) = focus {
            let left = l.heading.x + title_width + 12.;
            let width = l.grid.x + l.grid.width - left;
            draw_focus(
                canvas,
                theme,
                Rect::new(left, l.heading.y, width, 24.),
                &focus,
                fg,
            );
        }
        if self.spacious {
            for (rect, action, direction) in [
                (l.previous, CalendarAction::Previous, -1.),
                (l.next, CalendarAction::Next, 1.),
            ] {
                if self.hover == Some(action) {
                    render_utils::fill_rounded_rect(
                        canvas,
                        rect.inset(6., 0., 6., 0.),
                        crate::render_utils::dim_color(theme.colors.drawer.selection, 150. / 255.),
                        4.,
                    );
                }
                draw_chevron(canvas, rect.center(), direction, 0., fg);
            }
            if self.hover == Some(CalendarAction::Heading) {
                render_utils::fill_rect(
                    canvas,
                    Rect::new(
                        l.heading.x,
                        l.heading.y + l.heading.height - 4.,
                        title_width,
                        1.,
                    ),
                    theme.colors.drawer.accent,
                );
            }
        }
        let period_color = if self.hover == Some(CalendarAction::PeriodHeading)
            || matches!(self.picker, Some(Picker::Period(_)))
        {
            theme.colors.drawer.accent
        } else {
            fg
        };
        render_utils::draw_text_centered_bold(
            canvas,
            self.period.title(),
            l.period,
            font,
            size,
            period_color,
        );
        let year = self.period.year_label();
        let year_width = render_utils::measure_text_line(&year, font, 12.)
            .ceil()
            .min(l.year.width);
        let year_color = if self.hover == Some(CalendarAction::YearHeading)
            || matches!(self.picker, Some(Picker::Year(_)))
        {
            theme.colors.drawer.accent
        } else {
            fg
        };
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
            year_color,
        );
    }

    fn paint_grid(&self, canvas: &mut Pixmap, theme: &ThemeContext, l: CalendarLayout) {
        let fg = theme.colors.drawer.foreground;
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
                render_utils::draw_text_centered_bold(
                    canvas,
                    label,
                    rect,
                    font,
                    12.,
                    theme.colors.drawer.accent,
                );
            } else {
                render_utils::draw_text_centered(canvas, label, rect, font, 12., dim);
            }
        }
        for row in 0..=rows {
            let y = l.grid.y + WEEKDAY_HEADER + row as f32 * l.cell_height;
            render_utils::fill_rect(
                canvas,
                Rect::new(l.grid.x, y.round(), l.grid.width, 1.),
                crate::render_utils::dim_color(theme.colors.drawer.separator, 112. / 255.),
            );
        }
        for column in if l.week_number_width > 0. { 0 } else { 1 }..cols {
            let x = l.weekday_cell(column).x.round();
            render_utils::fill_rect(
                canvas,
                Rect::new(x, l.grid.y, 1., l.grid.height),
                crate::render_utils::dim_color(theme.colors.drawer.separator, 112. / 255.),
            );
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
        let selected = date == self.selected && !self.follow_today && !today;
        let holy = DiscordianDate::from_gregorian(date).holiday().is_some();
        let civil = self
            .federal_on(date)
            .map(|h| h.icon)
            .or_else(|| model::civil_observance(date).map(|(_, icon)| icon));
        let inset = cell.inset(2., 3., 2., 3.);
        if self.hover == Some(CalendarAction::Select(date)) {
            render_utils::fill_rounded_rect(
                canvas,
                inset,
                crate::render_utils::dim_color(theme.colors.drawer.muted, 0.14),
                4.,
            );
        }
        if today || selected {
            let color = if today {
                theme.colors.drawer.accent
            } else {
                crate::render_utils::dim_color(theme.colors.drawer.muted, 0.84)
            };
            render_utils::stroke_rounded_rect(
                canvas,
                inset,
                color,
                4.,
                if today { 1.5 } else { 1. },
            );
        }
        let badges = [
            civil.map(|icon| (icon, theme.colors.drawer.accent)),
            holy.then_some((HolidayIcon::Apple, DISCORDIAN_YELLOW)),
        ];
        let count = badges.iter().flatten().count();
        let font = &theme.fonts.family;
        let label_width = render_utils::measure_text_line(label, font, 13.);
        let placements = holiday_badge_bounds(cell, label_width, count);
        for ((icon, color), bounds) in badges.into_iter().flatten().zip(placements) {
            icon.paint(canvas, bounds, color);
        }
        if today {
            render_utils::draw_text_centered_bold(
                canvas,
                label,
                cell,
                font,
                13.,
                theme.colors.drawer.accent,
            );
        } else {
            render_utils::draw_text_centered(
                canvas,
                label,
                cell,
                font,
                13.,
                theme.colors.drawer.foreground,
            );
        }
    }

    fn paint_details(&self, canvas: &mut Pixmap, theme: &ThemeContext, l: CalendarLayout) {
        let fg = theme.colors.drawer.foreground;
        let font = &theme.fonts.family;
        let box_ = l.details;
        render_utils::fill_rounded_rect(
            canvas,
            box_,
            crate::render_utils::dim_color(theme.colors.drawer.background, 126. / 255.),
            5.,
        );
        let color = if self.hover == Some(CalendarAction::Collapse) {
            theme.colors.drawer.accent
        } else {
            fg
        };
        draw_chevron(canvas, l.collapse().center(), 0., -1., color);
        for (index, (tone, label)) in self.details().into_iter().enumerate() {
            let (inset, size, color) = match tone {
                DetailTone::Date => (47., 13., fg),
                DetailTone::Federal | DetailTone::Discordian | DetailTone::Observance => {
                    (20., 12., theme.colors.drawer.accent)
                }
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
        let Some(picker) = &self.picker else {
            return;
        };
        render_utils::fill_rounded_rect(canvas, l.menu, theme.colors.drawer.background, 5.);
        render_utils::stroke_rounded_rect(
            canvas,
            l.menu.inset(0.5, 0.5, 0.5, 0.5),
            crate::render_utils::dim_color(theme.colors.drawer.separator, 112. / 255.),
            5.,
            1.,
        );
        match picker {
            Picker::Mode(focus) => {
                for (i, view) in [View::Gregorian, View::Discordian].into_iter().enumerate() {
                    self.paint_choice(
                        canvas,
                        theme,
                        l.menu_row(i),
                        view.name(),
                        (
                            CalendarAction::Choose(view),
                            view == self.view,
                            view == *focus,
                        ),
                    );
                }
            }
            Picker::Period(focus) => {
                for (i, title) in self.view.periods().iter().enumerate() {
                    let rect = l.menu_cell(i, self.period_picker_columns(), 0., MENU_ROW);
                    self.paint_choice(
                        canvas,
                        theme,
                        rect,
                        title,
                        (
                            CalendarAction::ChoosePeriod(i),
                            i == self.period.index(),
                            i == *focus,
                        ),
                    );
                }
            }
            Picker::Year(year) => {
                let entered = year.digits.as_str();
                let hint = match self.view {
                    View::Gregorian => "Type year",
                    View::Discordian => "Type YOLD year",
                };
                let error = if year.invalid {
                    Some(format!(
                        "{}  ·  {}–{}",
                        entered,
                        self.view.displayed_year(MIN_YEAR),
                        self.view.displayed_year(MAX_YEAR),
                    ))
                } else {
                    None
                };
                let label =
                    error
                        .as_deref()
                        .unwrap_or(if entered.is_empty() { hint } else { entered });
                let input = l.year_entry().inset(3., 5., 3., 5.);
                render_utils::stroke_rounded_rect(
                    canvas,
                    input,
                    if year.invalid {
                        theme.colors.urgent
                    } else {
                        theme.colors.drawer.accent
                    },
                    4.,
                    1.,
                );
                render_utils::draw_text_ellipsis(
                    canvas,
                    label,
                    input.inset(0., 5., 0., 7.),
                    &theme.fonts.family,
                    12.,
                    if entered.is_empty() {
                        render_utils::dim_color(theme.colors.drawer.foreground, 0.75)
                    } else {
                        theme.colors.drawer.foreground
                    },
                );
                for row in 0..YEAR_ROWS {
                    let value = year.first + row;
                    self.paint_choice(
                        canvas,
                        theme,
                        l.year_row(row as usize),
                        &self.view.displayed_year(value).to_string(),
                        (
                            CalendarAction::ChooseYear(value),
                            value == self.period.year(),
                            value == year.focus && entered.is_empty(),
                        ),
                    );
                }
                let list_y = l.year_row(0).y;
                let list_height = YEAR_ROW * YEAR_ROWS as f32;
                let thumb = 11.;
                let ratio =
                    (year.first - MIN_YEAR) as f32 / (MAX_YEAR - MIN_YEAR - YEAR_ROWS + 1) as f32;
                render_utils::fill_rounded_rect(
                    canvas,
                    Rect::new(
                        l.menu.x + l.menu.width - 5.,
                        list_y + ratio * (list_height - thumb),
                        2.,
                        thumb,
                    ),
                    crate::render_utils::dim_color(theme.colors.drawer.separator, 112. / 255.),
                    1.,
                );
            }
        }
    }

    fn paint_choice(
        &self,
        canvas: &mut Pixmap,
        theme: &ThemeContext,
        rect: Rect,
        text: &str,
        (action, selected, focused): (CalendarAction, bool, bool),
    ) {
        if self.hover == Some(action) || focused {
            render_utils::fill_rounded_rect(
                canvas,
                rect.inset(1., 1., 1., 1.),
                crate::render_utils::dim_color(theme.colors.drawer.selection, 150. / 255.),
                4.,
            );
        }
        let label = rect.inset(0., 18., 0., 10.);
        let color = if selected {
            theme.colors.drawer.accent
        } else {
            theme.colors.drawer.foreground
        };
        render_utils::draw_text_ellipsis(canvas, text, label, &theme.fonts.family, 13., color);
        if selected {
            render_utils::fill_circle(
                canvas,
                Point::new(rect.x + rect.width - 10., rect.center().y),
                2.,
                theme.colors.drawer.accent,
            );
        }
    }

    fn set_today(&mut self, date: NaiveDate) -> bool {
        if self.today == date {
            return false;
        }
        self.today = date;
        if self.follow_today {
            self.select(date);
        }
        true
    }
}

/// Keep the text at the center of its full cell. Badges seek the largest
/// non-overlapping fit against the upper-right corner, then shrink together.
fn holiday_badge_bounds(cell: Rect, label_width: f32, count: usize) -> Vec<Rect> {
    if count == 0 {
        return Vec::new();
    }
    let center = cell.center();
    let text = Rect::new(
        center.x - label_width / 2. - 1.,
        center.y - 7.5,
        label_width + 2.,
        15.,
    );
    let right = cell.x + cell.width - 3.;
    let top = cell.y + 3.;
    let space = 1.;
    let overlaps = |a: Rect, b: Rect| {
        a.x < b.x + b.width && a.x + a.width > b.x && a.y < b.y + b.height && a.y + a.height > b.y
    };
    let mut size = (cell.height * 0.37).clamp(6., 11.);
    while size >= 3.5 {
        for stacked in [false, true] {
            let boxes: Vec<_> = (0..count)
                .map(|i| {
                    let x = right
                        - size
                        - if stacked {
                            0.
                        } else {
                            (count - i - 1) as f32 * (size + space)
                        };
                    let y = top
                        + if stacked {
                            i as f32 * (size + space)
                        } else {
                            0.
                        };
                    Rect::new(x, y, size, size)
                })
                .collect();
            if boxes.iter().all(|&r| {
                r.x >= cell.x + 1.
                    && r.y + r.height <= cell.y + cell.height - 2.
                    && !overlaps(r, text)
            }) {
                return boxes;
            }
        }
        size -= 0.5;
    }
    Vec::new()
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
                } else if self.picker.take().is_some() {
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
            InputEvent::Scroll { dy, .. } if dy.is_finite() && dy != 0. => {
                let Some(Picker::Year(year)) = self.picker.as_mut() else {
                    return PopupEventResult::Ignored;
                };
                year.scroll(dy.signum() as i32);
                self.hover = None;
                PopupEventResult::Handled
            }
            InputEvent::KeyPress { key, modifiers } => self.keyboard(key, modifiers),
            _ => PopupEventResult::Ignored,
        }
    }

    fn pointer_left(&mut self) -> bool {
        self.hover.take().is_some()
    }

    fn update(&mut self) -> bool {
        let date = self
            .group
            .as_ref()
            .and_then(|group| {
                group
                    .snapshot()
                    .map(|(observer, _)| observer.civil_time(group.utc()).0.date_naive())
            })
            .unwrap_or_else(|| Local::now().date_naive());
        self.set_today(date)
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    fn date(y: i32, m: u32, d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, d).unwrap()
    }

    #[test]
    fn december_eighth_holyday_is_a_neon_yellow_apple_in_both_views() {
        let eight = date(2026, 12, 8);
        let nine = date(2026, 12, 9);
        assert!(DiscordianDate::from_gregorian(eight).holiday().is_some());
        let cfg = CalendarConfig::default();
        let mut calendar = CalendarPopup::for_date(&cfg, true, true, nine);
        let theme = crate::lunar::tests::test_theme();
        for scale in [1, 2] {
            for view in [View::Gregorian, View::Discordian] {
                calendar.activate(CalendarAction::Choose(view));
                let mut image = Pixmap::new(52 * scale, 34 * scale).unwrap();
                hyprdeck_core::popup::with_scale(scale as f32, || {
                    calendar.paint_day(&mut image, &theme, Rect::new(0., 0., 52., 34.), eight, "8");
                });
                assert_eq!(image.pixel(26 * scale, 2 * scale).unwrap().alpha(), 0);
                let pixels = image.pixels();
                assert!(
                    pixels
                        .iter()
                        .any(|p| p.red() == 255 && p.green() == 255 && p.blue() == 0)
                );
            }
        }
    }

    #[test]
    fn coincident_federal_and_discordian_icons_fit_alongside_date() {
        let date = date(2024, 2, 19);
        let mut calendar = CalendarPopup::for_date(&CalendarConfig::default(), true, false, date);
        calendar.set_today(date.succ_opt().unwrap());
        let theme = crate::lunar::tests::test_theme();
        assert_eq!(
            calendar.federal_on(date).unwrap().icon,
            HolidayIcon::Capitol
        );
        assert!(DiscordianDate::from_gregorian(date).holiday().is_some());
        for (width, height) in [(34, 34), (54, 34), (34, 18)] {
            let bounds = Rect::new(0., 0., width as f32, height as f32);
            let positions = holiday_badge_bounds(
                bounds,
                render_utils::measure_text_line("19", &theme.fonts.family, 13.),
                2,
            );
            assert_eq!(positions.len(), 2);
            assert_eq!(positions[0].y, 3.);
            assert_eq!(positions[1].x + positions[1].width, width as f32 - 3.);
            for scale in [1, 2] {
                let mut picture = Pixmap::new(width * scale, height * scale).unwrap();
                let mut plain = picture.clone();
                hyprdeck_core::popup::with_scale(scale as f32, || {
                    calendar.paint_day(&mut picture, &theme, bounds, date, "19");
                    calendar.paint_day(&mut plain, &theme, bounds, date.pred_opt().unwrap(), "19");
                });
                fn color(p: &tiny_skia::PremultipliedColorU8) -> bool {
                    p.red() > 185 && p.green() > 185 && p.blue() > 185
                }
                // Exact day-number pixel positions are identical on a holiday and an ordinary cell.
                let numeral = |im: &Pixmap| {
                    im.pixels()
                        .iter()
                        .enumerate()
                        .filter_map(|(i, p)| color(p).then_some(i))
                        .collect::<Vec<_>>()
                };
                assert!(!numeral(&plain).is_empty());
                assert_eq!(numeral(&picture), numeral(&plain));
                for site in positions.iter() {
                    assert!(picture.pixels().iter().enumerate().any(|(i, p)| {
                        let x = (i % (width * scale) as usize) as f32 / scale as f32;
                        let y = (i / (width * scale) as usize) as f32 / scale as f32;
                        site.contains(Point::new(x, y))
                            && ((p.red() == p.green() && p.red() > 70 && p.blue() == 0)
                                || (p.green() > 112 && p.blue() > 112 && p.red() < 130))
                    }));
                }
            }
        }
    }

    #[test]
    fn st_patricks_is_a_clover_and_a_named_non_federal_observance() {
        let date = date(2026, 3, 17);
        let calendar = CalendarPopup::for_date(&CalendarConfig::default(), true, true, date);
        assert_eq!(
            model::civil_observance(date),
            Some(("St. Patrick's Day", HolidayIcon::Clover))
        );
        assert!(calendar.federal_on(date).is_none());
        assert_eq!(
            calendar.details()[1],
            (DetailTone::Observance, "St. Patrick's Day".into())
        );
    }

    #[test]
    fn december_midnight_rollover_reserves_cyan_border_for_today() {
        let eight = date(2026, 12, 8);
        let nine = date(2026, 12, 9);
        let cfg = CalendarConfig::default();
        let mut calendar = CalendarPopup::for_date(&cfg, true, true, eight);
        // Selecting Dec 8 (even while it's today) is intentional and remains
        // the details date after midnight. Only Dec 9 is now cyan.
        calendar.activate(CalendarAction::Select(eight));
        assert!(calendar.set_today(nine));
        assert_eq!(calendar.selected, eight);
        assert_eq!(calendar.today, nine);
        assert!(!calendar.set_today(nine));
        let theme = crate::lunar::tests::test_theme();
        for scale in [1u32, 2] {
            let b = Rect::new(0., 0., 376., 370.);
            let mut image = Pixmap::new(376 * scale, 370 * scale).unwrap();
            let layout = calendar.layout(b);
            let cell = |date| {
                let i = calendar
                    .cells
                    .iter()
                    .position(|cell| *cell == Some(date))
                    .unwrap();
                layout.day_cell(i % 7, i / 7)
            };
            let eight_cell = cell(eight);
            let nine_cell = cell(nine);
            hyprdeck_core::popup::with_scale(scale as f32, || {
                calendar.render(&mut image, &theme, b)
            });
            let interior = |cell: Rect| {
                image
                    .pixel(
                        ((cell.x + 8.) * scale as f32) as u32,
                        ((cell.y + 8.) * scale as f32) as u32,
                    )
                    .unwrap()
            };
            assert_eq!(
                interior(eight_cell).alpha(),
                0,
                "the selected date is outlined, not filled"
            );
            assert_eq!(interior(nine_cell).alpha(), 0, "today is not filled");
            let today_border = image
                .pixel(
                    (nine_cell.center().x * scale as f32) as u32,
                    ((nine_cell.y + 2.) * scale as f32) as u32,
                )
                .unwrap();
            assert!(today_border.alpha() > 0 && today_border.blue() > today_border.red());
        }
        calendar.activate(CalendarAction::FollowToday);
        assert_eq!(calendar.selected, nine);
        calendar.set_today(date(2027, 1, 1));
        assert_eq!(calendar.selected, date(2027, 1, 1));
        assert_eq!(calendar.period.year(), 2027);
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
        assert!(!popup.expanded);
        assert_eq!(
            popup.details(),
            [
                (DetailTone::Date, "Friday, July 3, 2026".into()),
                (DetailTone::Federal, "Independence Day (observed)".into()),
                (DetailTone::Note, "Holiday falls on Sat, Jul 4, 2026".into()),
            ]
        );
        let heading = initial.heading.center();
        assert!(matches!(
            activate_at(&mut popup, heading),
            PopupEventResult::Handled
        ));
        assert!(popup.expanded);
        let before_menu = popup.layout(bounds());
        assert!(matches!(
            activate_at(&mut popup, heading),
            PopupEventResult::Handled
        ));
        assert_eq!(popup.picker, Some(Picker::Mode(View::Gregorian)));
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
        assert!(popup.picker.is_none());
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
        assert!(popup.picker.is_none());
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
        assert!(popup.picker.is_some());
        assert!(matches!(
            activate_at(&mut popup, day),
            PopupEventResult::Handled
        ));
        assert!(popup.picker.is_none());
        assert_eq!(popup.selected, today);
        assert!(matches!(
            activate_at(&mut popup, day),
            PopupEventResult::Handled
        ));
        assert_eq!(popup.selected, target);
    }

    fn key(popup: &mut CalendarPopup, key: u32) -> PopupEventResult {
        popup.handle_event(&InputEvent::KeyPress { key, modifiers: 0 }, bounds())
    }

    fn wheel(popup: &mut CalendarPopup, dy: f32) -> PopupEventResult {
        popup.handle_event(&InputEvent::Scroll { dx: 0., dy }, bounds())
    }

    fn card_geometry(l: CalendarLayout) -> [f32; 6] {
        [
            l.grid.y,
            l.grid.height,
            l.tib.y,
            l.tib.height,
            l.details.y,
            l.details.height,
        ]
    }

    #[test]
    fn both_period_pickers_overlay_compact_and_expanded_calendars() {
        for system in [CalendarSystem::Gregorian, CalendarSystem::Discordian] {
            for expanded in [false, true] {
                let cfg = CalendarConfig {
                    system: system.clone(),
                    ..CalendarConfig::default()
                };
                let mut popup = CalendarPopup::for_date(&cfg, true, expanded, date(2024, 2, 29));
                for width in [266., 320., 376., 448.] {
                    let b = Rect::new(7., 14., width, 900.);
                    let initial = popup.layout(b);
                    for action in [CalendarAction::PeriodHeading, CalendarAction::YearHeading] {
                        popup.activate(action);
                        let shown = popup.layout(b);
                        assert_eq!(card_geometry(shown), card_geometry(initial));
                        assert!(
                            shown.menu.x >= b.x && shown.menu.x + shown.menu.width <= b.x + width
                        );
                        assert!(shown.menu.y + shown.menu.height <= shown.details.y);
                        assert!(matches!(key(&mut popup, 0xff1b), PopupEventResult::Handled));
                    }
                }
                let heading = popup.layout(bounds()).period.center();
                assert!(matches!(
                    activate_at(&mut popup, heading),
                    PopupEventResult::Handled
                ));
                let columns = popup.period_picker_columns();
                let choices: Vec<_> = (0..popup.view.periods().len())
                    .map(|i| {
                        let rect = popup.layout(bounds()).menu_cell(i, columns, 0., MENU_ROW);
                        popup.hit(rect.center(), popup.layout(bounds()))
                    })
                    .collect();
                assert_eq!(
                    choices,
                    (0..popup.view.periods().len())
                        .map(|i| Some(CalendarAction::ChoosePeriod(i)))
                        .collect::<Vec<_>>(),
                );
                assert!(matches!(wheel(&mut popup, 1.), PopupEventResult::Ignored));
                let row = popup
                    .layout(bounds())
                    .menu_cell(1, columns, 0., MENU_ROW)
                    .center();
                assert!(matches!(
                    activate_at(&mut popup, row),
                    PopupEventResult::Handled
                ));
                assert!(popup.picker.is_none());
                assert_eq!(popup.expanded, expanded);
                assert_eq!(popup.period.index(), 1);
            }
        }
    }

    #[test]
    fn year_picker_scroll_type_backspace_and_exact_commit_are_bounded() {
        for system in [CalendarSystem::Gregorian, CalendarSystem::Discordian] {
            let cfg = CalendarConfig {
                system,
                ..CalendarConfig::default()
            };
            let mut popup = CalendarPopup::for_date(&cfg, true, false, date(2024, 2, 29));
            let date_heading = popup.layout(bounds()).year.center();
            assert!(matches!(wheel(&mut popup, 1.), PopupEventResult::Ignored));
            assert!(matches!(
                activate_at(&mut popup, date_heading),
                PopupEventResult::Handled
            ));
            assert!(matches!(wheel(&mut popup, 1.), PopupEventResult::Handled));
            assert!(matches!(
                popup.picker,
                Some(Picker::Year(YearPicker {
                    first: 2023,
                    focus: 2025,
                    ..
                }))
            ));
            assert!(matches!(key(&mut popup, 0xff50), PopupEventResult::Handled));
            assert!(matches!(wheel(&mut popup, -1.), PopupEventResult::Handled));
            assert!(matches!(
                popup.picker,
                Some(Picker::Year(YearPicker {
                    first: MIN_YEAR,
                    focus: MIN_YEAR,
                    ..
                }))
            ));
            assert!(matches!(key(&mut popup, 0xff57), PopupEventResult::Handled));
            assert!(matches!(wheel(&mut popup, 1.), PopupEventResult::Handled));
            assert!(matches!(&popup.picker, Some(Picker::Year(year))
                    if year.first == MAX_YEAR - YEAR_ROWS + 1 && year.focus == MAX_YEAR));
            let value = if popup.view == View::Gregorian {
                "20255"
            } else {
                "31911"
            };
            for digit in value.bytes() {
                assert!(matches!(
                    key(&mut popup, digit.into()),
                    PopupEventResult::Handled
                ));
            }
            assert!(matches!(key(&mut popup, 0xff0d), PopupEventResult::Handled));
            assert!(matches!(
                popup.picker,
                Some(Picker::Year(YearPicker { invalid: true, .. }))
            ));
            assert_eq!(popup.selected, date(2024, 2, 29));
            assert!(matches!(key(&mut popup, 0xff08), PopupEventResult::Handled));
            assert!(matches!(key(&mut popup, 0xff8d), PopupEventResult::Handled));
            assert_eq!(popup.selected, date(2025, 2, 28));
            assert!(popup.picker.is_none());
            assert!(!popup.expanded);
            assert!(matches!(wheel(&mut popup, 1.), PopupEventResult::Ignored));
            assert!(matches!(
                activate_at(&mut popup, date_heading),
                PopupEventResult::Handled
            ));
            let y = popup.layout(bounds()).year_row(3).center();
            assert!(matches!(
                activate_at(&mut popup, y),
                PopupEventResult::Handled
            ));
            assert_eq!(popup.selected, date(2026, 2, 28));
            assert!(!popup.expanded);
        }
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
        assert!(matches!(
            popup.keyboard(0xff53, 0),
            PopupEventResult::Handled
        ));
        assert_eq!(popup.selected, date(2024, 3, 1));
        assert!(popup.set_today(date(2024, 2, 29)));
        assert_eq!(popup.selected, date(2024, 3, 1));
        assert!(matches!(
            popup.keyboard(0xff50, 0),
            PopupEventResult::Handled
        ));
        assert_eq!(popup.selected, popup.today);
        assert!(popup.set_today(date(2024, 3, 1)));
        assert_eq!(popup.selected, popup.today);
        assert!(matches!(
            popup.keyboard(0xff0d, 0),
            PopupEventResult::Handled
        ));
        assert_eq!(popup.picker, Some(Picker::Mode(View::Discordian)));
        assert!(matches!(
            popup.keyboard(0xff52, 0),
            PopupEventResult::Handled
        ));
        assert_eq!(popup.picker, Some(Picker::Mode(View::Gregorian)));
        assert!(matches!(
            popup.keyboard(0xff0d, 0),
            PopupEventResult::Handled
        ));
        assert_eq!(popup.view, View::Gregorian);
        assert!(matches!(
            popup.keyboard(0xff56, 0),
            PopupEventResult::Handled
        ));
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
        assert!(!popup.expanded);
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

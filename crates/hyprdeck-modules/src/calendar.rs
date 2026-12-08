//! Calendar module — displays the current date.
//!
//! Supports three display systems: Gregorian (default), Discordian, and Custom.
//! The popup renders a self-contained month/season grid using the table widget.

use chrono::{DateTime, Datelike as _, Local, NaiveDate};
use serde::Deserialize;

use hyprdeck_core::widgets::{CellStyle, TableCell, TableConfig, compute_table_size, draw_table};
use hyprdeck_core::{
    ConfigField, ConfigFieldType, EventResult, InputEvent, ModuleConfigSchema, PanelModule, Pixmap,
    PopupContent, PopupEventResult, Rect, Size, ThemeContext, UpdateContext,
};

use crate::render_utils;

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
#[derive(Debug, Default, Deserialize)]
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
    /// Custom strftime format for Gregorian display (overrides default).
    pub date_format: Option<String>,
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

// ── Discordian calendar (display string) ───────────────────────────────────────

fn is_leap_year(year: i32) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

/// Convert a Gregorian date to its Discordian equivalent as a display string.
///
/// Reference: <https://en.wikipedia.org/wiki/Discordian_calendar>
fn to_discordian(date: NaiveDate) -> String {
    let year = date.year() + 1166;
    let doy = date.ordinal() as i32;
    let leap = is_leap_year(date.year());

    if leap && date.month() == 2 && date.day() == 29 {
        return format!("St. Tib's Day, YOLD {year}");
    }

    let doy = if leap && doy > 60 { doy - 1 } else { doy };

    const SEASONS: [&str; 5] = [
        "Chaos",
        "Discord",
        "Confusion",
        "Bureaucracy",
        "The Aftermath",
    ];
    const DAYS: [&str; 5] = [
        "Sweetmorn",
        "Boomtime",
        "Pungenday",
        "Prickle-Prickle",
        "Setting Orange",
    ];

    let idx = doy - 1;
    let season = SEASONS[(idx / 73) as usize];
    let season_day = (idx % 73) + 1;
    let weekday = DAYS[(idx % 5) as usize];

    format!("{weekday}, {season} {season_day}, YOLD {year}")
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
        let mut popup = CalendarPopup::new(&self.config.system);
        popup.set_spacious(self.fill_popup_width);
        Some(Box::new(popup))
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

// ── Gregorian calendar data ────────────────────────────────────────────────────

fn gregorian_month_table(
    year: i32,
    month: u32,
    today: Option<u32>,
) -> (TableConfig, Vec<Vec<TableCell>>) {
    let config = TableConfig {
        columns: 7,
        column_headers: ["Su", "Mo", "Tu", "We", "Th", "Fr", "Sa"]
            .iter()
            .map(|s| s.to_string())
            .collect(),
        title: Some(format!("{} {}", gregorian_month_name(month), year)),
        cell_width: 32.0,
        cell_height: 26.0,
        title_height: 30.0,
        header_height: 24.0,
        cell_font_size: 13.0,
        header_font_size: 11.0,
        title_font_size: 14.0,
        highlight_radius: 4.0,
    };

    let first_day = NaiveDate::from_ymd_opt(year, month, 1).unwrap();
    let first_weekday = first_day.weekday().num_days_from_sunday() as usize;
    let days_in_month = days_in_gregorian_month(year, month);

    let mut rows: Vec<Vec<TableCell>> = Vec::new();
    let mut current_row: Vec<TableCell> = Vec::new();

    // Leading blanks
    for _ in 0..first_weekday {
        current_row.push(TableCell::default());
    }

    // Day cells
    for day in 1..=days_in_month {
        let style = if today == Some(day) {
            CellStyle::Highlighted
        } else {
            CellStyle::Normal
        };
        current_row.push(TableCell {
            text: day.to_string(),
            style,
        });
        if current_row.len() == 7 {
            rows.push(current_row);
            current_row = Vec::new();
        }
    }

    // Trailing blanks to fill the last row
    if !current_row.is_empty() {
        while current_row.len() < 7 {
            current_row.push(TableCell::default());
        }
        rows.push(current_row);
    }

    (config, rows)
}

fn days_in_gregorian_month(year: i32, month: u32) -> u32 {
    let next = if month == 12 {
        NaiveDate::from_ymd_opt(year + 1, 1, 1)
    } else {
        NaiveDate::from_ymd_opt(year, month + 1, 1)
    };
    let first = NaiveDate::from_ymd_opt(year, month, 1).unwrap();
    next.unwrap().signed_duration_since(first).num_days() as u32
}

fn gregorian_month_name(month: u32) -> &'static str {
    match month {
        1 => "January",
        2 => "February",
        3 => "March",
        4 => "April",
        5 => "May",
        6 => "June",
        7 => "July",
        8 => "August",
        9 => "September",
        10 => "October",
        11 => "November",
        12 => "December",
        _ => "Unknown",
    }
}

// ── Discordian calendar data ───────────────────────────────────────────────────

const DISCORDIAN_SEASONS: [&str; 5] = [
    "Chaos",
    "Discord",
    "Confusion",
    "Bureaucracy",
    "The Aftermath",
];

const DISCORDIAN_WEEKDAYS: [&str; 5] = ["SM", "BT", "PD", "PP", "SO"];

fn discordian_season_table(
    year: i32,
    season_index: usize,
    today_season_day: Option<u32>,
) -> (TableConfig, Vec<Vec<TableCell>>) {
    let yold = year + 1166;

    let config = TableConfig {
        columns: 5,
        column_headers: DISCORDIAN_WEEKDAYS.iter().map(|s| s.to_string()).collect(),
        title: Some(format!(
            "{}, YOLD {}",
            DISCORDIAN_SEASONS[season_index], yold
        )),
        cell_width: 38.0,
        cell_height: 26.0,
        title_height: 30.0,
        header_height: 24.0,
        cell_font_size: 13.0,
        header_font_size: 11.0,
        title_font_size: 14.0,
        highlight_radius: 4.0,
    };

    let mut rows: Vec<Vec<TableCell>> = Vec::new();
    let mut current_row: Vec<TableCell> = Vec::new();

    for day in 1..=73u32 {
        let style = if today_season_day == Some(day) {
            CellStyle::Highlighted
        } else {
            CellStyle::Normal
        };
        current_row.push(TableCell {
            text: day.to_string(),
            style,
        });
        if current_row.len() == 5 {
            rows.push(current_row);
            current_row = Vec::new();
        }
    }

    // Trailing blanks (73 = 14×5 + 3, so last row has 3 days + 2 blanks)
    if !current_row.is_empty() {
        while current_row.len() < 5 {
            current_row.push(TableCell::default());
        }
        rows.push(current_row);
    }

    (config, rows)
}

/// Compute the current Discordian season index (0–4) and day within that season (1–73).
///
/// On St. Tib's Day (Feb 29 of a leap year) returns (0, 59) as a best-effort
/// approximation — the intercalary day sits between Chaos 59 and Chaos 60.
fn gregorian_to_discordian_season(date: NaiveDate) -> (usize, u32) {
    let doy = date.ordinal(); // 1-based
    let leap = is_leap_year(date.year());

    if leap && date.month() == 2 && date.day() == 29 {
        return (0, 59);
    }

    let doy = if leap && doy > 60 { doy - 1 } else { doy };

    let season_index = ((doy - 1) / 73) as usize;
    let season_day = ((doy - 1) % 73) + 1;
    (season_index, season_day)
}

// ── Calendar popup ─────────────────────────────────────────────────────────────

/// Popup content for the calendar module — renders a self-contained grid using the table widget.
pub struct CalendarPopup {
    config: TableConfig,
    rows: Vec<Vec<TableCell>>,
    fill_width: bool,
    system: CalendarSystem,
    date: NaiveDate,
}

impl CalendarPopup {
    pub fn new(system: &CalendarSystem) -> Self {
        Self::for_date(system, Local::now().date_naive())
    }

    fn set_spacious(&mut self, spacious: bool) {
        self.fill_width = spacious;
        if spacious {
            self.config.cell_height = 36.;
            self.config.title_height = 34.;
            self.config.header_height = 28.;
        }
    }

    fn for_date(system: &CalendarSystem, now: NaiveDate) -> Self {
        let (config, rows) = match system {
            CalendarSystem::Gregorian => {
                gregorian_month_table(now.year(), now.month(), Some(now.day()))
            }
            CalendarSystem::Discordian => {
                let date = now;
                let (season_idx, season_day) = gregorian_to_discordian_season(date);
                discordian_season_table(now.year(), season_idx, Some(season_day))
            }
            CalendarSystem::Custom => {
                gregorian_month_table(now.year(), now.month(), Some(now.day()))
            }
        };
        Self {
            config,
            rows,
            fill_width: false,
            system: system.clone(),
            date: now,
        }
    }
}

impl PopupContent for CalendarPopup {
    fn desired_size(&self, _theme: &ThemeContext) -> Size {
        let table_size = compute_table_size(&self.config, self.rows.len());
        let padding = if self.fill_width { 12.0 } else { 24.0 };
        Size::new(table_size.width + padding, table_size.height + padding)
    }

    fn render(&self, canvas: &mut Pixmap, theme: &ThemeContext, bounds: Rect) {
        let bold_font = theme
            .fonts
            .bold_family
            .as_deref()
            .unwrap_or(&theme.fonts.family);
        let mono_font = theme
            .fonts
            .mono_family
            .as_deref()
            .unwrap_or(&theme.fonts.family);

        let fg = theme.colors.foreground;
        let header_color = [fg[0], fg[1], fg[2], (fg[3] as f32 * 0.5) as u8];

        let mut config = self.config.clone();
        let mut grid = bounds;
        if self.fill_width {
            // Equal columns span the card, with a small inset at either edge.
            config.cell_width = (bounds.width - 12.).max(0.) / config.columns as f32;
            let scale = (config.cell_width / 26.).clamp(0.5, 1.);
            config.cell_font_size *= scale;
            config.header_font_size *= scale;
            if let Some(period) = config.title.take() {
                let title_width = bounds.width.min(108.);
                let y = bounds.y + 4.;
                render_utils::draw_text(
                    canvas,
                    "Calendar",
                    Rect::new(bounds.x + 6., y, title_width, config.title_height),
                    &theme.fonts.family,
                    14.,
                    [106, 222, 250, 255],
                );
                let available = (bounds.width - title_width - 12.).max(0.);
                let measured =
                    (render_utils::measure_text_line(&period, bold_font, 14.) + 2.).ceil();
                let period_width = measured.min(available);
                let draw_period = if measured <= available {
                    render_utils::draw_text
                } else {
                    render_utils::draw_text_ellipsis
                };
                draw_period(
                    canvas,
                    &period,
                    Rect::new(
                        (bounds.x + bounds.width) - 6. - period_width,
                        y,
                        period_width,
                        config.title_height,
                    ),
                    bold_font,
                    14.,
                    fg,
                );
                grid.y += config.title_height;
                grid.height -= config.title_height;
            }
        }
        draw_table(
            canvas,
            grid,
            &config,
            &self.rows,
            theme.colors.foreground,
            theme.colors.background,
            theme.colors.accent,
            header_color,
            theme.colors.foreground,
            &theme.fonts.family,
            bold_font,
            mono_font,
        );
    }

    fn handle_event(&mut self, _event: &InputEvent, _bounds: Rect) -> PopupEventResult {
        PopupEventResult::Ignored
    }

    fn update(&mut self) -> bool {
        let today = Local::now().date_naive();
        if today == self.date {
            return false;
        }
        let mut next = Self::for_date(&self.system, today);
        next.set_spacious(self.fill_width);
        *self = next;
        true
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

    // ── Discordian display string ──────────────────────────────────────────────

    #[test]
    fn discordian_jan1_2024() {
        let s = to_discordian(date(2024, 1, 1));
        assert_eq!(s, "Sweetmorn, Chaos 1, YOLD 3190");
    }

    #[test]
    fn discordian_st_tibs_day_2024() {
        let s = to_discordian(date(2024, 2, 29));
        assert_eq!(s, "St. Tib's Day, YOLD 3190");
    }

    #[test]
    fn discordian_dec31_2024() {
        let s = to_discordian(date(2024, 12, 31));
        assert_eq!(s, "Setting Orange, The Aftermath 73, YOLD 3190");
    }

    #[test]
    fn discordian_non_leap_mar1() {
        let s = to_discordian(date(2023, 3, 1));
        assert!(s.contains("Chaos"), "expected Chaos season, got: {s}");
    }

    #[test]
    fn discordian_leap_mar1_shifts_correctly() {
        let s = to_discordian(date(2024, 3, 1));
        let s_non_leap = to_discordian(date(2023, 3, 1));
        let remove_yold = |s: &str| -> String { s.split(", YOLD").next().unwrap_or("").to_owned() };
        assert_eq!(remove_yold(&s), remove_yold(&s_non_leap));
    }

    // ── Gregorian table data ───────────────────────────────────────────────────

    #[test]
    fn gregorian_april_2026() {
        let (config, rows) = gregorian_month_table(2026, 4, Some(15));
        assert_eq!(config.columns, 7);
        assert_eq!(config.title, Some("April 2026".into()));
        // April 1, 2026 is a Wednesday (index 3 from Sunday)
        assert_eq!(rows[0][0].text, ""); // Sun
        assert_eq!(rows[0][1].text, ""); // Mon
        assert_eq!(rows[0][2].text, ""); // Tue
        assert_eq!(rows[0][3].text, "1"); // Wed
        // Day 15 should be highlighted
        let day15 = rows.iter().flatten().find(|c| c.text == "15").unwrap();
        assert!(matches!(day15.style, CellStyle::Highlighted));
    }

    #[test]
    fn gregorian_february_leap_year() {
        let (_, rows) = gregorian_month_table(2024, 2, Some(29));
        let all_days: Vec<&str> = rows
            .iter()
            .flatten()
            .filter(|c| !c.text.is_empty())
            .map(|c| c.text.as_str())
            .collect();
        assert_eq!(all_days.last().unwrap(), &"29");
    }

    // ── Discordian table data ──────────────────────────────────────────────────

    #[test]
    fn discordian_season_has_73_days() {
        let (config, rows) = discordian_season_table(2026, 0, Some(1));
        assert_eq!(config.columns, 5);
        let all_days: Vec<&str> = rows
            .iter()
            .flatten()
            .filter(|c| !c.text.is_empty())
            .map(|c| c.text.as_str())
            .collect();
        assert_eq!(all_days.len(), 73);
        assert_eq!(all_days[0], "1");
        assert_eq!(all_days[72], "73");
    }

    #[test]
    fn gregorian_to_discordian_jan_1() {
        let (season, day) = gregorian_to_discordian_season(date(2026, 1, 1));
        assert_eq!(season, 0); // Chaos
        assert_eq!(day, 1);
    }

    #[test]
    fn gregorian_to_discordian_dec_31() {
        let (season, day) = gregorian_to_discordian_season(date(2026, 12, 31));
        assert_eq!(season, 4); // The Aftermath
        assert_eq!(day, 73);
    }

    #[test]
    fn days_in_month_correct() {
        assert_eq!(days_in_gregorian_month(2026, 2), 28);
        assert_eq!(days_in_gregorian_month(2024, 2), 29); // leap
        assert_eq!(days_in_gregorian_month(2026, 4), 30);
        assert_eq!(days_in_gregorian_month(2026, 1), 31);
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

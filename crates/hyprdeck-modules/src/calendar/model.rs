//! Calendar arithmetic and observances shared by the popup renderer and input.
use super::holiday_icons::HolidayIcon;
use chrono::{Datelike as _, Days, Months, NaiveDate, Weekday};

pub(super) const MIN_YEAR: i32 = 1;
pub(super) const MAX_YEAR: i32 = 9999;
const YOLD_OFFSET: i32 = 1166;
pub(super) const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];
pub(super) const SEASONS: [&str; 5] = [
    "Chaos",
    "Discord",
    "Confusion",
    "Bureaucracy",
    "The Aftermath",
];
const DISCORDIAN_WEEKDAYS: [&str; 5] = [
    "Sweetmorn",
    "Boomtime",
    "Pungenday",
    "Prickle-Prickle",
    "Setting Orange",
];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum DiscordianDate {
    Regular { season: usize, day: u32 },
    StTib,
}

impl DiscordianDate {
    pub(super) fn from_gregorian(date: NaiveDate) -> Self {
        if date.month() == 2 && date.day() == 29 {
            return Self::StTib;
        }
        let ordinal = date.ordinal0() - u32::from(date.leap_year() && date.month() > 2);
        Self::Regular {
            season: (ordinal / 73) as usize,
            day: ordinal % 73 + 1,
        }
    }

    fn weekday_column(self) -> Option<usize> {
        match self {
            Self::Regular { season, day } => Some((season * 73 + day as usize - 1) % 5),
            Self::StTib => None,
        }
    }

    pub(super) fn position(self) -> (usize, u32) {
        match self {
            Self::Regular { season, day } => (season, day),
            Self::StTib => (0, 59),
        }
    }

    fn gregorian(self, year: i32) -> Option<NaiveDate> {
        match self {
            Self::StTib => NaiveDate::from_ymd_opt(year, 2, 29),
            Self::Regular { season, day } => {
                let start = NaiveDate::from_yo_opt(year, 1)?;
                let ordinal = season as u32 * 73 + day;
                NaiveDate::from_yo_opt(year, ordinal + u32::from(start.leap_year() && ordinal > 59))
            }
        }
    }

    pub(super) fn holiday(self) -> Option<&'static str> {
        // Principia Discordia, perpetual date converter:
        // https://www.principiadiscordia.com/book/41.php
        match self {
            Self::StTib => Some("St. Tib's Day"),
            Self::Regular { season, day: 5 } => {
                Some(["Mungday", "Mojoday", "Syaday", "Zaraday", "Maladay"][season])
            }
            Self::Regular { season, day: 50 } => {
                Some(["Chaoflux", "Discoflux", "Confuflux", "Bureflux", "Afflux"][season])
            }
            _ => None,
        }
    }
}

pub(super) fn to_discordian(date: NaiveDate) -> String {
    let yold = date.year() + YOLD_OFFSET;
    let value = DiscordianDate::from_gregorian(date);
    let Some(column) = value.weekday_column() else {
        return format!("St. Tib's Day, YOLD {yold}");
    };
    let (season, day) = value.position();
    format!(
        "{}, {} {day}, YOLD {yold}",
        DISCORDIAN_WEEKDAYS[column], SEASONS[season]
    )
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum View {
    Gregorian,
    Discordian,
}

impl View {
    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Gregorian => "Gregorian",
            Self::Discordian => "Discordian",
        }
    }

    pub(super) fn other(self) -> Self {
        match self {
            Self::Gregorian => Self::Discordian,
            Self::Discordian => Self::Gregorian,
        }
    }

    pub(super) fn period(self, date: NaiveDate) -> Period {
        match self {
            Self::Gregorian => Period::Month(date.year(), date.month()),
            Self::Discordian => Period::Season(
                date.year(),
                DiscordianDate::from_gregorian(date).position().0,
            ),
        }
    }

    pub(super) fn periods(self) -> &'static [&'static str] {
        match self {
            Self::Gregorian => &MONTHS,
            Self::Discordian => &SEASONS,
        }
    }

    pub(super) fn displayed_year(self, year: i32) -> i32 {
        match self {
            Self::Gregorian => year,
            Self::Discordian => year + YOLD_OFFSET,
        }
    }

    pub(super) fn parse_year(self, digits: &str) -> Option<i32> {
        let input: i32 = digits.parse().ok()?;
        let year = match self {
            Self::Gregorian => input,
            Self::Discordian => input.checked_sub(YOLD_OFFSET)?,
        };
        (MIN_YEAR..=MAX_YEAR).contains(&year).then_some(year)
    }

    pub(super) fn choose_period(self, date: NaiveDate, index: usize) -> Option<NaiveDate> {
        self.in_period(date, date.year(), index)
    }

    pub(super) fn choose_year(self, date: NaiveDate, year: i32) -> Option<NaiveDate> {
        self.in_period(date, year, self.period(date).index())
    }

    fn in_period(self, date: NaiveDate, year: i32, index: usize) -> Option<NaiveDate> {
        if !(MIN_YEAR..=MAX_YEAR).contains(&year) || index >= self.periods().len() {
            return None;
        }
        match self {
            Self::Gregorian => {
                let month = index as u32 + 1;
                // February 29 and the 31st clamp to the target month's last day.
                (1..=date.day())
                    .rev()
                    .find_map(|day| NaiveDate::from_ymd_opt(year, month, day))
            }
            Self::Discordian => {
                let value = DiscordianDate::from_gregorian(date);
                if value == DiscordianDate::StTib
                    && index == 0
                    && let Some(st_tib) = value.gregorian(year)
                {
                    return Some(st_tib);
                }
                DiscordianDate::Regular {
                    season: index,
                    day: value.position().1,
                }
                .gregorian(year)
            }
        }
    }

    pub(super) fn jump(self, date: NaiveDate, forward: bool) -> Option<NaiveDate> {
        match self {
            Self::Gregorian if forward => date.checked_add_months(Months::new(1)),
            Self::Gregorian => date.checked_sub_months(Months::new(1)),
            Self::Discordian => {
                let (season, day) = DiscordianDate::from_gregorian(date).position();
                let next = date.year() * 5 + season as i32 + if forward { 1 } else { -1 };
                DiscordianDate::Regular {
                    season: next.rem_euclid(5) as usize,
                    day,
                }
                .gregorian(next.div_euclid(5))
            }
        }
        .filter(|date| (MIN_YEAR..=MAX_YEAR).contains(&date.year()))
    }

    pub(super) fn move_days(self, date: NaiveDate, offset: i32) -> Option<NaiveDate> {
        if self == Self::Discordian && offset.abs() == 5 {
            // Week jumps keep the Discordian weekday. The intercalary day is
            // independently selectable with left/right, but isn't a weekday.
            let step = offset.signum();
            let mut next = date;
            for _ in 0..5 {
                next = next.checked_add_signed(chrono::TimeDelta::days(step.into()))?;
                if DiscordianDate::from_gregorian(next) == DiscordianDate::StTib {
                    next = next.checked_add_signed(chrono::TimeDelta::days(step.into()))?;
                }
            }
            Some(next)
        } else {
            date.checked_add_signed(chrono::TimeDelta::days(offset.into()))
        }
        .filter(|date| (MIN_YEAR..=MAX_YEAR).contains(&date.year()))
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Period {
    Month(i32, u32),
    Season(i32, usize),
}

impl Period {
    pub(super) fn year(self) -> i32 {
        match self {
            Self::Month(year, _) | Self::Season(year, _) => year,
        }
    }

    pub(super) fn year_label(self) -> String {
        match self {
            Self::Month(year, _) => year.to_string(),
            Self::Season(year, _) => format!("YOLD {}", year + YOLD_OFFSET),
        }
    }

    pub(super) fn index(self) -> usize {
        match self {
            Self::Month(_, month) => (month - 1) as usize,
            Self::Season(_, season) => season,
        }
    }

    pub(super) fn title(self) -> &'static str {
        match self {
            Self::Month(..) => MONTHS[self.index()],
            Self::Season(..) => SEASONS[self.index()],
        }
    }

    pub(super) fn cols(self) -> usize {
        match self {
            Self::Month(..) => 7,
            Self::Season(..) => 5,
        }
    }

    pub(super) fn weekday_labels(self, first: Weekday, single: bool) -> Vec<&'static str> {
        match self {
            Self::Month(..) => {
                let short = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
                let one = ["M", "T", "W", "T", "F", "S", "S"];
                let labels = if single { &one } else { &short };
                (0..7)
                    .map(|i| labels[(i + first.num_days_from_monday() as usize) % 7])
                    .collect()
            }
            Self::Season(..) if single => ["S", "B", "P", "P", "S"].to_vec(),
            Self::Season(..) => ["Swe", "Boo", "Pun", "Pri", "Set"].to_vec(),
        }
    }

    pub(super) fn weekday_column(self, date: NaiveDate, first: Weekday) -> Option<usize> {
        match self {
            Self::Month(..) => Some(
                (date.weekday().num_days_from_monday() as usize + 7
                    - first.num_days_from_monday() as usize)
                    % 7,
            ),
            Self::Season(..) => DiscordianDate::from_gregorian(date).weekday_column(),
        }
    }

    pub(super) fn intercalary(self) -> Option<NaiveDate> {
        match self {
            Self::Season(year, 0) => DiscordianDate::StTib.gregorian(year),
            _ => None,
        }
    }

    pub(super) fn grid(self, first: Weekday) -> Vec<Option<NaiveDate>> {
        let mut dates: Vec<NaiveDate> = match self {
            Self::Month(year, month) => (1..=31)
                .map_while(|day| NaiveDate::from_ymd_opt(year, month, day))
                .collect(),
            Self::Season(year, season) => (1..=73)
                .filter_map(|day| DiscordianDate::Regular { season, day }.gregorian(year))
                .collect(),
        };
        let Some(first_date) = dates.first().copied() else {
            return Vec::new();
        };
        let leading = self.weekday_column(first_date, first).unwrap_or_default();
        let mut cells = vec![None; leading];
        cells.extend(dates.drain(..).map(Some));
        cells.resize(cells.len().next_multiple_of(self.cols()), None);
        cells
    }

    pub(super) fn holidays(self) -> Vec<FederalHoliday> {
        federal_holidays(self.year())
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct FederalHoliday {
    pub name: &'static str,
    pub icon: HolidayIcon,
    pub actual: NaiveDate,
    pub observed: NaiveDate,
}

impl FederalHoliday {
    pub(super) fn is_on(self, date: NaiveDate) -> bool {
        date == self.actual || date == self.observed
    }
}

fn fixed(year: i32, month: u32, day: u32) -> Option<NaiveDate> {
    NaiveDate::from_ymd_opt(year, month, day)
}

fn weekday_on_or_after(date: NaiveDate, target: Weekday) -> Option<NaiveDate> {
    let days = (target.num_days_from_monday() + 7 - date.weekday().num_days_from_monday()) % 7;
    date.checked_add_days(Days::new(days.into()))
}

fn monday(year: i32, month: u32, nth: u32) -> Option<NaiveDate> {
    weekday_on_or_after(fixed(year, month, (nth - 1) * 7 + 1)?, Weekday::Mon)
}

fn thanksgiving(year: i32) -> Option<NaiveDate> {
    weekday_on_or_after(fixed(year, 11, 22)?, Weekday::Thu)
}

fn memorial_day(year: i32) -> Option<NaiveDate> {
    let end = fixed(year, 5, 31)?;
    end.checked_sub_days(Days::new(end.weekday().num_days_from_monday().into()))
}

fn holiday_date(
    name: &'static str,
    icon: HolidayIcon,
    actual: Option<NaiveDate>,
) -> Option<FederalHoliday> {
    let actual = actual?;
    let observed = match actual.weekday() {
        Weekday::Sat => actual.pred_opt().unwrap_or(actual),
        Weekday::Sun => actual.succ_opt().unwrap_or(actual),
        _ => actual,
    };
    Some(FederalHoliday {
        name,
        icon,
        actual,
        observed,
    })
}

fn federal_holidays(year: i32) -> Vec<FederalHoliday> {
    // Current nationwide OPM schedule, standard Mon–Fri workweek. Inauguration
    // Day is locality-specific; dates aren't a reconstruction of historical law.
    // https://www.opm.gov/policy-data-oversight/pay-leave/federal-holidays/
    [
        ("New Year's Day", HolidayIcon::Firework, fixed(year, 1, 1)),
        (
            "Birthday of Martin Luther King, Jr.",
            HolidayIcon::Podium,
            monday(year, 1, 3),
        ),
        (
            "Washington's Birthday",
            HolidayIcon::Capitol,
            monday(year, 2, 3),
        ),
        ("Memorial Day", HolidayIcon::Wreath, memorial_day(year)),
        (
            "Juneteenth National Independence Day",
            HolidayIcon::BrokenChain,
            fixed(year, 6, 19),
        ),
        ("Independence Day", HolidayIcon::Flag, fixed(year, 7, 4)),
        ("Labor Day", HolidayIcon::Hammer, monday(year, 9, 1)),
        ("Columbus Day", HolidayIcon::Ship, monday(year, 10, 2)),
        ("Veterans Day", HolidayIcon::Medal, fixed(year, 11, 11)),
        ("Thanksgiving Day", HolidayIcon::Turkey, thanksgiving(year)),
        ("Christmas Day", HolidayIcon::Pine, fixed(year, 12, 25)),
        // If next January 1 is a Saturday, OPM observes it on December 31 here.
        (
            "New Year's Day",
            HolidayIcon::Firework,
            fixed(year + 1, 1, 1),
        ),
    ]
    .into_iter()
    .filter_map(|(name, icon, date)| holiday_date(name, icon, date))
    .filter(|holiday| holiday.actual.year() == year || holiday.observed.year() == year)
    .collect()
}

pub(super) fn civil_observance(date: NaiveDate) -> Option<(&'static str, HolidayIcon)> {
    match (date.month(), date.day()) {
        (3, 17) => Some(("St. Patrick's Day", HolidayIcon::Clover)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(year: i32, month: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(year, month, day).unwrap()
    }

    #[test]
    fn each_national_holiday_has_a_distinct_mark_and_observed_dates_share_it() {
        let holidays = federal_holidays(2026);
        assert_eq!(holidays.len(), 11);
        let icons: std::collections::HashSet<_> = holidays.iter().map(|h| h.icon as u8).collect();
        assert_eq!(icons.len(), 11);
        let displayed_icon = |date: NaiveDate| {
            federal_holidays(date.year())
                .into_iter()
                .find(|holiday| holiday.is_on(date))
                .map(|holiday| holiday.icon)
        };
        assert_eq!(displayed_icon(d(2026, 12, 25)), Some(HolidayIcon::Pine));
        assert_eq!(displayed_icon(d(2027, 12, 24)), Some(HolidayIcon::Pine));
        assert_eq!(displayed_icon(d(2027, 12, 31)), Some(HolidayIcon::Firework));
        assert_eq!(displayed_icon(d(2028, 1, 1)), Some(HolidayIcon::Firework));
    }

    #[test]
    fn matching_opm_2026_and_cross_year_2027() {
        let holidays = federal_holidays(2026);
        let expected = [
            (1, 1),
            (1, 19),
            (2, 16),
            (5, 25),
            (6, 19),
            (7, 3),
            (9, 7),
            (10, 12),
            (11, 11),
            (11, 26),
            (12, 25),
        ];
        assert_eq!(
            holidays
                .iter()
                .map(|h| (h.observed.month(), h.observed.day()))
                .collect::<Vec<_>>(),
            expected
        );
        let observed = |date: NaiveDate| {
            federal_holidays(date.year())
                .into_iter()
                .find(|h| h.is_on(date))
        };
        assert_eq!(holidays[5].actual, d(2026, 7, 4));
        let new_year = observed(d(2027, 12, 31)).unwrap();
        assert_eq!(new_year.actual, d(2028, 1, 1));
        assert_eq!(observed(d(2028, 1, 1)), Some(new_year));
        assert_eq!(observed(d(2027, 7, 5)).unwrap().actual, d(2027, 7, 4));
        assert_eq!(observed(d(2027, 12, 24)).unwrap().actual, d(2027, 12, 25));
    }

    #[test]
    fn gregorian_layout_respects_first_weekday_and_label_width() {
        let p = Period::Month(2026, 4);
        assert_eq!(
            p.weekday_labels(Weekday::Mon, false),
            ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"]
        );
        assert_eq!(
            p.weekday_labels(Weekday::Sun, true),
            ["S", "M", "T", "W", "T", "F", "S"]
        );
        assert_eq!(p.grid(Weekday::Mon)[2], Some(d(2026, 4, 1)));
        assert_eq!(p.grid(Weekday::Sun)[3], Some(d(2026, 4, 1)));
        assert_eq!(
            Period::Month(2024, 2)
                .grid(Weekday::Mon)
                .into_iter()
                .flatten()
                .last(),
            Some(d(2024, 2, 29))
        );
    }

    #[test]
    fn discordian_year_roundtrip_keeps_73_days_and_continuous_weekdays() {
        for year in [1900, 2000, 2024, 2026, 2100] {
            let mut regular = 0;
            for date in d(year, 1, 1)
                .iter_days()
                .take_while(|date| date.year() == year)
            {
                let dd = DiscordianDate::from_gregorian(date);
                assert_eq!(dd.gregorian(year), Some(date));
                if let Some(column) = dd.weekday_column() {
                    assert_eq!(column, regular % 5);
                    regular += 1;
                }
            }
            assert_eq!(regular, 365);
            for season in 0..5 {
                let period = Period::Season(year, season);
                let grid = period.grid(Weekday::Sun);
                assert_eq!(grid.iter().flatten().count(), 73);
                assert_eq!(grid.iter().position(Option::is_some), Some(season * 73 % 5));
            }
        }
        assert_eq!(
            to_discordian(d(2024, 1, 1)),
            "Sweetmorn, Chaos 1, YOLD 3190"
        );
        assert_eq!(to_discordian(d(2024, 2, 29)), "St. Tib's Day, YOLD 3190");
        assert_eq!(
            to_discordian(d(2024, 3, 1)),
            "Setting Orange, Chaos 60, YOLD 3190"
        );
        assert_eq!(
            to_discordian(d(2024, 12, 31)),
            "Setting Orange, The Aftermath 73, YOLD 3190"
        );
        assert_eq!(Period::Season(2024, 0).intercalary(), Some(d(2024, 2, 29)));
        assert_eq!(Period::Season(2026, 0).intercalary(), None);
    }

    #[test]
    fn ten_principia_holy_days_are_on_fifth_and_fiftieth() {
        let names = [
            ("Mungday", "Chaoflux"),
            ("Mojoday", "Discoflux"),
            ("Syaday", "Confuflux"),
            ("Zaraday", "Bureflux"),
            ("Maladay", "Afflux"),
        ];
        for (season, (apostle, season_holiday)) in names.into_iter().enumerate() {
            for day in 1..=73 {
                let expected = match day {
                    5 => Some(apostle),
                    50 => Some(season_holiday),
                    _ => None,
                };
                assert_eq!(DiscordianDate::Regular { season, day }.holiday(), expected);
            }
        }
        assert_eq!(DiscordianDate::StTib.holiday(), Some("St. Tib's Day"));
    }

    #[test]
    fn period_and_year_pickers_clamp_leap_dates_and_validate_displayed_year() {
        assert_eq!(View::Gregorian.parse_year("1"), Some(1));
        assert_eq!(View::Gregorian.parse_year("9999"), Some(9999));
        assert_eq!(View::Gregorian.parse_year("0"), None);
        assert_eq!(View::Gregorian.parse_year("10000"), None);
        assert_eq!(View::Discordian.parse_year("1166"), None);
        assert_eq!(View::Discordian.parse_year("1167"), Some(1));
        assert_eq!(View::Discordian.parse_year("11165"), Some(9999));
        assert_eq!(View::Discordian.parse_year("11166"), None);
        assert_eq!(
            View::Gregorian.choose_period(d(2024, 1, 31), 1),
            Some(d(2024, 2, 29))
        );
        assert_eq!(
            View::Gregorian.choose_year(d(2024, 2, 29), 2025),
            Some(d(2025, 2, 28))
        );
        assert_eq!(
            View::Discordian.choose_year(d(2024, 2, 29), 2028),
            Some(d(2028, 2, 29))
        );
        assert_eq!(
            View::Discordian.choose_year(d(2024, 2, 29), 2025),
            Some(d(2025, 2, 28))
        );
        let day = View::Discordian.choose_period(d(2024, 2, 29), 4).unwrap();
        assert_eq!(DiscordianDate::from_gregorian(day).position(), (4, 59));
        assert_eq!(View::Discordian.choose_period(d(2024, 2, 29), 5), None);
        for view in [View::Gregorian, View::Discordian] {
            assert_eq!(view.jump(d(1, 1, 1), false), None);
            assert_eq!(view.jump(d(9999, 12, 31), true), None);
            assert_eq!(view.move_days(d(1, 1, 1), -1), None);
            assert_eq!(view.move_days(d(9999, 12, 31), 1), None);
        }
    }

    #[test]
    fn navigation_preserves_period_day_and_accounts_for_leap() {
        assert_eq!(
            View::Gregorian.jump(d(2024, 1, 31), true),
            Some(d(2024, 2, 29))
        );
        assert_eq!(
            View::Gregorian.jump(d(2025, 1, 31), false),
            Some(d(2024, 12, 31))
        );
        assert_eq!(
            View::Discordian.jump(d(2024, 12, 31), true),
            Some(d(2025, 3, 14))
        );
        assert_eq!(
            View::Discordian.move_days(d(2024, 2, 28), 1),
            Some(d(2024, 2, 29))
        );
        assert_eq!(
            View::Discordian.move_days(d(2024, 2, 28), 5),
            Some(d(2024, 3, 5))
        );
        assert_eq!(
            View::Discordian.move_days(d(2024, 3, 5), -5),
            Some(d(2024, 2, 28))
        );
    }
}

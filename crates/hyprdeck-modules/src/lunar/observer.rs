use super::{
    LunarConfig,
    local_sky::{self, SkyBody, Track},
};
use chrono::{DateTime, Local};
use jiff::{Timestamp, tz::TimeZone};

const ROCHESTER: Preset = Preset(
    "Rochester, NY",
    local_sky::LAT,
    local_sky::LON,
    "America/New_York",
);
const CITIES: &[Preset] = &[
    ROCHESTER,
    Preset("New York City", 40.7128, -74.0060, "America/New_York"),
    Preset("San Francisco", 37.7749, -122.4194, "America/Los_Angeles"),
    Preset("London", 51.5074, -0.1278, "Europe/London"),
    Preset("Tromsø", 69.6492, 18.9553, "Europe/Oslo"),
    Preset("Cape Town", -33.9249, 18.4241, "Africa/Johannesburg"),
    Preset("Tokyo", 35.6762, 139.6503, "Asia/Tokyo"),
    Preset("Sydney", -33.8688, 151.2093, "Australia/Sydney"),
];

struct Preset(&'static str, f64, f64, &'static str);

enum ObserverClock {
    City(TimeZone),
    Device,
}

impl ObserverClock {
    fn named(name: &str) -> Self {
        TimeZone::get(name).map_or(Self::Device, Self::City)
    }

    fn bounds(&self, utc: i64) -> Option<(i64, i64)> {
        match self {
            Self::City(zone) => {
                let t = Timestamp::from_second(utc).ok()?.to_zoned(zone.clone());
                let start = t.start_of_day().ok()?.timestamp().as_second();
                let end = t
                    .date()
                    .tomorrow()
                    .ok()?
                    .to_zoned(zone.clone())
                    .ok()?
                    .timestamp()
                    .as_second();
                Some((start, end))
            }
            Self::Device => {
                let t = DateTime::from_timestamp(utc, 0)?.with_timezone(&Local);
                local_sky::day_bounds(t.date_naive(), &Local)
            }
        }
        .filter(|(start, end)| start < end)
    }

    fn format(&self, utc: i64, format: &str) -> Option<String> {
        Some(match self {
            Self::City(zone) => Timestamp::from_second(utc)
                .ok()?
                .to_zoned(zone.clone())
                .strftime(format)
                .to_string(),
            Self::Device => DateTime::from_timestamp(utc, 0)?
                .with_timezone(&Local)
                .format(format)
                .to_string(),
        })
    }

    fn label(&self) -> &'static str {
        match self {
            Self::City(_) => "City time",
            Self::Device => "Device time",
        }
    }
}

pub(super) struct Observer {
    pub label: String,
    coords: Option<(f64, f64)>,
    clock: ObserverClock,
}

impl Observer {
    pub fn configured_coordinates(c: &LunarConfig) -> Option<(f64, f64)> {
        match (c.latitude, c.longitude) {
            (None, None) => Some((local_sky::LAT, local_sky::LON)),
            (Some(a), Some(b)) if (-90.0..=90.).contains(&a) && (-180.0..=180.).contains(&b) => {
                Some((a, b))
            }
            _ => None,
        }
    }

    pub fn from_config(c: &LunarConfig) -> Self {
        let coords = Self::configured_coordinates(c);
        let rochester = coords == Some((local_sky::LAT, local_sky::LON));
        let default = if rochester {
            ROCHESTER.0
        } else {
            "Local observer"
        };
        let label = c
            .observer_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(default)
            .chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .take(50)
            .collect();
        let clock = if rochester {
            ObserverClock::named(ROCHESTER.3)
        } else {
            ObserverClock::Device
        };
        Self {
            coords,
            label,
            clock,
        }
    }

    fn from_preset(preset: &Preset) -> Self {
        Self {
            label: preset.0.into(),
            coords: Some((preset.1, preset.2)),
            clock: ObserverClock::named(preset.3),
        }
    }

    pub fn track(&self, body: SkyBody, utc: i64) -> Option<Track> {
        let (lat, lon) = self.coords?;
        let (start, end) = self.clock.bounds(utc)?;
        Some(Track::for_day(body, utc, lat, lon, start, end))
    }

    pub fn date_label(&self, utc: i64) -> String {
        let date = self
            .clock
            .format(utc, "%a, %b %-d · UTC%:z")
            .unwrap_or_default();
        format!("{date} · {}", self.clock.label())
    }

    pub fn event_clock(&self, track: &Track, utc: i64) -> String {
        self.clock
            .format(track.event_minute(utc), "%H:%M")
            .unwrap_or_default()
    }
}

pub(super) struct ObserverPicker {
    pub choices: Vec<Observer>,
    pub selected: usize,
    pub open: bool,
}

impl ObserverPicker {
    pub fn new(config: &LunarConfig) -> Self {
        let configured = Observer::from_config(config);
        // The known Rochester coordinates already use the same city clock.
        // Custom coordinates use the device clock and remain a separate choice.
        let is_rochester = configured.coords == Some((ROCHESTER.1, ROCHESTER.2));
        let presets = CITIES
            .iter()
            .skip(usize::from(is_rochester))
            .map(Observer::from_preset);
        Self {
            choices: std::iter::once(configured).chain(presets).collect(),
            selected: 0,
            open: false,
        }
    }

    pub fn current(&self) -> &Observer {
        &self.choices[self.selected]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stamp(value: &str) -> i64 {
        DateTime::parse_from_rfc3339(value).unwrap().timestamp()
    }

    #[test]
    fn city_days_follow_civil_dates_and_dst_instead_of_device_or_fixed_offset() {
        let zone = ObserverClock::named("America/New_York");
        assert!(matches!(zone, ObserverClock::City(_)));
        for (utc, start, end, offset) in [
            (
                "2026-03-08T05:30:00Z",
                "2026-03-08T05:00:00Z",
                "2026-03-09T04:00:00Z",
                "-05:00",
            ),
            (
                "2026-03-08T07:30:00Z",
                "2026-03-08T05:00:00Z",
                "2026-03-09T04:00:00Z",
                "-04:00",
            ),
            (
                "2026-11-01T05:30:00Z",
                "2026-11-01T04:00:00Z",
                "2026-11-02T05:00:00Z",
                "-04:00",
            ),
            (
                "2026-11-01T06:30:00Z",
                "2026-11-01T04:00:00Z",
                "2026-11-02T05:00:00Z",
                "-05:00",
            ),
        ] {
            assert_eq!(zone.bounds(stamp(utc)), Some((stamp(start), stamp(end))));
            assert_eq!(zone.format(stamp(utc), "%:z").as_deref(), Some(offset));
        }
        let tokyo = ObserverClock::named("Asia/Tokyo");
        let utc = stamp("2026-12-08T16:00:00Z");
        assert_eq!(
            tokyo.bounds(utc),
            Some((stamp("2026-12-08T15:00:00Z"), stamp("2026-12-09T15:00:00Z")))
        );
        assert_eq!(
            tokyo.format(utc, "%a, %b %-d · UTC%:z").as_deref(),
            Some("Wed, Dec 9 · UTC+09:00")
        );
        assert_eq!(ObserverClock::named("Invalid/Zone").label(), "Device time");
    }

    #[test]
    fn configured_location_remains_first_and_the_default_is_not_duplicated() {
        let default = ObserverPicker::new(&toml::from_str("").unwrap());
        assert_eq!(default.current().label, ROCHESTER.0);
        assert_eq!(
            default
                .choices
                .iter()
                .filter(|o| o.label == ROCHESTER.0)
                .count(),
            1
        );
        let custom = ObserverPicker::new(
            &toml::from_str("observer_name='Front porch'\nlatitude=43.2\nlongitude=-77.9").unwrap(),
        );
        assert_eq!(custom.current().label, "Front porch");
        assert_eq!(custom.current().clock.label(), "Device time");
        assert_eq!(custom.choices[1].label, ROCHESTER.0);
        assert!(
            custom
                .choices
                .iter()
                .skip(1)
                .all(|o| o.clock.label() == "City time")
        );
    }
}

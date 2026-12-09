//! Native, aligned hourly charts for the selected SpaceTime location.
use chrono::{NaiveDate, NaiveDateTime, Timelike};
use hyprdeck_core::{Pixmap, Point, Rect, ThemeContext};
use serde::Deserialize;

use crate::{render_utils as draw, weather::TemperatureUnit};

pub(super) const HEIGHT: f32 = 633.;
const LEFT: f32 = 37.;
const RIGHT: f32 = 37.;
const UV: [u8; 4] = [190, 161, 250, 255];
const AQI: [u8; 4] = [128, 214, 174, 255];
const GOLD: [u8; 4] = [255, 194, 100, 255];
const DEW: [u8; 4] = [113, 209, 170, 255];
const RAIN: [u8; 4] = [53, 150, 235, 200];
// Shared series ink for wind speed and precipitation probability.
const CYAN: [u8; 4] = [68, 228, 255, 255];

#[derive(Debug, Deserialize, PartialEq)]
pub(super) struct Forecast {
    time: Vec<String>,
    #[serde(default)]
    temperature_2m: Vec<Option<f32>>,
    #[serde(default)]
    dew_point_2m: Vec<Option<f32>>,
    #[serde(default)]
    precipitation: Vec<Option<f32>>,
    #[serde(default)]
    precipitation_probability: Vec<Option<f32>>,
    #[serde(default)]
    wind_speed_10m: Vec<Option<f32>>,
    #[serde(default)]
    wind_gusts_10m: Vec<Option<f32>>,
    #[serde(default)]
    wind_direction_10m: Vec<Option<f32>>,
    #[serde(default)]
    uv_index: Field,
}

#[derive(Debug, Deserialize, PartialEq)]
pub(super) struct AirQuality {
    current: Option<AirCurrent>,
    hourly: Option<AirHourly>,
}
#[derive(Debug, Deserialize, PartialEq)]
struct AirCurrent {
    us_aqi: Option<f32>,
}
#[derive(Debug, Deserialize, PartialEq)]
struct AirHourly {
    time: Vec<String>,
    us_aqi: Field,
}
impl AirQuality {
    pub(super) fn current(&self) -> Option<f32> {
        self.current.as_ref().and_then(|v| valid_index(v.us_aqi))
    }

    fn aligned(&self, times: &[String]) -> Field {
        let Some(hourly) = &self.hourly else {
            return Vec::new();
        };
        let by_time: std::collections::HashMap<_, _> = hourly
            .time
            .iter()
            .take(180)
            .zip(&hourly.us_aqi)
            .map(|(t, aqi)| (t.as_str(), valid_index(*aqi)))
            .collect();
        times
            .iter()
            .take(250)
            .map(|t| by_time.get(t.as_str()).copied().flatten())
            .collect()
    }
}
fn valid_index(v: Option<f32>) -> Option<f32> {
    v.filter(|v| v.is_finite() && *v >= 0.)
}
pub(super) fn index_text(v: Option<f32>, decimals: usize) -> String {
    valid_index(v).map_or_else(|| "–".into(), |v| format!("{v:.decimals$}"))
}

type Field = Vec<Option<f32>>;
type Convert = fn(f32) -> f32;

struct Series {
    points: Vec<(f32, Option<f32>)>,
}

impl Series {
    fn bounds(&self) -> impl Iterator<Item = f32> + '_ {
        self.points.iter().filter_map(|(_, v)| *v)
    }
}

#[derive(Clone, Copy)]
struct Plot {
    rect: Rect,
    min: f32,
    max: f32,
}

impl Plot {
    fn point(self, fraction: f32, value: f32) -> Point {
        Point::new(
            self.rect.x + self.rect.width * fraction,
            self.rect.y
                + self.rect.height
                    * (1. - ((value - self.min) / (self.max - self.min)).clamp(0., 1.)),
        )
    }

    fn series(self, canvas: &mut Pixmap, series: &Series, ink: [u8; 4]) {
        let mut previous: Option<(f32, Point)> = None;
        for &(x, value) in &series.points {
            let next = value.map(|value| self.point(x, value));
            if let (Some((last_x, last)), Some(next)) = (previous, next)
                && x >= last_x
                && x - last_x <= 2.1 / 240.
            {
                draw::draw_line(canvas, last, next, ink, 1.45);
            }
            previous = next.map(|point| (x, point));
        }
    }
}

fn field(field: &Field, i: usize) -> Option<f32> {
    field.get(i).copied().flatten().filter(|v| v.is_finite())
}

fn arrow(canvas: &mut Pixmap, center: Point, bearing: f32) {
    // Meteorological bearing is where the wind comes from. The arrow
    // points where the wind is going (north wind points down/south).
    let (sin, cos) = bearing.to_radians().sin_cos();
    let (dx, dy) = (-sin, cos);
    let pt = |major: f32, side: f32| {
        Point::new(
            center.x + major * dx - side * dy,
            center.y + major * dy + side * dx,
        )
    };
    draw::draw_line(canvas, pt(-3.4, 0.), pt(3.4, 0.), CYAN, 1.1);
    draw::draw_line(canvas, pt(3.4, 0.), pt(0.5, -2.1), CYAN, 1.1);
    draw::draw_line(canvas, pt(3.4, 0.), pt(0.5, 2.1), CYAN, 1.1);
}

fn compass(degrees: f32) -> &'static str {
    ["N", "NE", "E", "SE", "S", "SW", "W", "NW"]
        [((degrees.rem_euclid(360.) / 45.).round() as usize) % 8]
}

impl Forecast {
    pub(super) fn available(&self) -> bool {
        self.time
            .first()
            .and_then(|t| t.get(..10))
            .is_some_and(|date| NaiveDate::parse_from_str(date, "%Y-%m-%d").is_ok())
            && [
                &self.temperature_2m,
                &self.dew_point_2m,
                &self.precipitation,
                &self.precipitation_probability,
                &self.wind_speed_10m,
                &self.wind_gusts_10m,
                &self.wind_direction_10m,
            ]
            .iter()
            .any(|series| series.iter().any(Option::is_some))
    }

    pub(super) fn render(
        &self,
        canvas: &mut Pixmap,
        theme: &ThemeContext,
        width: f32,
        y: f32,
        unit: &TemperatureUnit,
        (hover, air): (Option<f32>, Option<&AirQuality>),
    ) {
        let Ok(start) = NaiveDate::parse_from_str(&self.time[0][..10], "%Y-%m-%d") else {
            return;
        };
        let plot_width = (width - LEFT - RIGHT).max(1.);
        let samples: Vec<_> = self
            .time
            .iter()
            .take(250)
            .enumerate()
            .filter_map(|(i, raw)| {
                let ts = NaiveDateTime::parse_from_str(raw, "%Y-%m-%dT%H:%M").ok()?;
                let day = ts.date().signed_duration_since(start).num_days();
                (0..10).contains(&day).then_some((
                    i,
                    (day as f32 * 24. + ts.hour() as f32 + 0.5) / 240.,
                    ts,
                ))
            })
            .collect();
        let series = |f: &Field, convert: Convert| Series {
            points: samples
                .iter()
                .map(|&(i, x, _)| (x, field(f, i).map(convert)))
                .collect(),
        };
        let (temp, wind, amount, degree, velocity, depth): (Convert, Convert, Convert, _, _, _) =
            match unit {
                TemperatureUnit::Fahrenheit => (
                    |t| t * 1.8 + 32.,
                    |w| w / 1.609344,
                    |p| p / 25.4,
                    "°F",
                    "mph",
                    "in",
                ),
                TemperatureUnit::Celsius => (|t| t, |w| w, |p| p, "°C", "km/h", "mm"),
            };
        let temperatures = series(&self.temperature_2m, temp);
        let dew = series(&self.dew_point_2m, temp);
        let speeds = series(&self.wind_speed_10m, wind);
        let gusts = series(&self.wind_gusts_10m, wind);
        let rainfall = series(&self.precipitation, amount);
        let probability = series(&self.precipitation_probability, |v| v);
        let air_field = air.map(|air| air.aligned(&self.time)).unwrap_or_default();
        let aqi = series(&air_field, |v| v);
        let uv = series(&self.uv_index, |v| v);
        let (mut lo, mut hi) = temperatures
            .bounds()
            .chain(dew.bounds())
            .fold((f32::INFINITY, f32::NEG_INFINITY), |(lo, hi), t| {
                (lo.min(t), hi.max(t))
            });
        if !lo.is_finite() {
            (lo, hi) = (0., 10.);
        }
        lo = (lo / 5.).floor() * 5.;
        hi = ((hi / 5.).ceil() * 5.).max(lo + 10.);
        let rain_step = if depth == "in" { 0.05 } else { 1. };
        let max_rain = (rainfall.bounds().fold(0., f32::max) / rain_step)
            .ceil()
            .max(1.)
            * rain_step;
        let max_wind = (speeds.bounds().chain(gusts.bounds()).fold(0., f32::max) / 5.)
            .ceil()
            .max(2.)
            * 5.;
        let plot = |offset, min, max| Plot {
            rect: Rect::new(LEFT, y + offset, plot_width, 67.),
            min,
            max,
        };
        let temperature = plot(50., lo, hi);
        let rain = plot(154., 0., max_rain);
        let chance = Plot { max: 100., ..rain };
        let wind_plot = plot(258., 0., max_wind);
        let uv_top = (uv.bounds().fold(0., f32::max) / 2.).ceil().max(2.) * 2.;
        let aqi_top = (aqi.bounds().fold(0., f32::max) / 50.).ceil().max(2.) * 50.;
        let uv_plot = plot(370., 0., uv_top);
        let aqi_plot = plot(474., 0., aqi_top);
        let text = |c: &mut Pixmap, label: &str, x, yy, w, ink| {
            draw::draw_text_ellipsis(
                c,
                label,
                Rect::new(x, yy, w, 14.),
                &theme.fonts.family,
                11.,
                ink,
            );
        };
        text(
            canvas,
            "HOURLY · LOCAL TIME",
            12.,
            y + 2.,
            width - 24.,
            theme.colors.drawer.muted,
        );
        for d in 0..10 {
            let Some(day) = start.checked_add_days(chrono::Days::new(d)) else {
                continue;
            };
            draw::draw_text_centered(
                canvas,
                &day.format("%a").to_string(),
                Rect::new(
                    LEFT + plot_width * d as f32 / 10.,
                    y + 16.,
                    plot_width / 10.,
                    15.,
                ),
                &theme.fonts.family,
                10.,
                theme.colors.drawer.foreground,
            );
        }
        let grid = |c: &mut Pixmap, p: Plot| {
            for i in 0..=10 {
                let x = i as f32 / 10.;
                draw::draw_line(
                    c,
                    p.point(x, p.min),
                    p.point(x, p.max),
                    crate::render_utils::dim_color(theme.colors.drawer.separator, 50. / 255.),
                    0.7,
                );
            }
            for value in [p.min, f32::midpoint(p.min, p.max), p.max] {
                draw::draw_line(
                    c,
                    p.point(0., value),
                    p.point(1., value),
                    crate::render_utils::dim_color(theme.colors.drawer.separator, 50. / 255.),
                    0.7,
                );
            }
        };
        for p in [temperature, rain, wind_plot, uv_plot, aqi_plot] {
            grid(canvas, p);
        }
        let axis = |c: &mut Pixmap, p: Plot, labels: [&str; 3], x, ink| {
            for (j, label) in labels.iter().enumerate() {
                text(
                    c,
                    label,
                    x,
                    p.rect.y + p.rect.height * j as f32 / 2. - 7.,
                    32.,
                    ink,
                );
            }
        };
        text(
            canvas,
            &format!("Temperature {degree}"),
            12.,
            y + 34.,
            150.,
            GOLD,
        );
        text(canvas, "Dew point", width / 2., y + 34., 115., DEW);
        axis(
            canvas,
            temperature,
            [&format!("{hi:.0}"), "", &format!("{lo:.0}")],
            10.,
            theme.colors.drawer.muted,
        );
        temperature.series(canvas, &temperatures, GOLD);
        temperature.series(canvas, &dew, DEW);

        text(
            canvas,
            &format!("Precipitation ({depth}/h)"),
            12.,
            y + 138.,
            150.,
            [98, 190, 255, 255],
        );
        text(canvas, "Chance %", width / 2., y + 138., 115., CYAN);
        let top = if depth == "in" {
            format!("{max_rain:.2}")
        } else {
            format!("{max_rain:.0}")
        };
        axis(
            canvas,
            rain,
            [&top, "", "0"],
            10.,
            theme.colors.drawer.muted,
        );
        axis(canvas, chance, ["100", "", "0"], width - RIGHT + 5., CYAN);
        for &(fraction, value) in &rainfall.points {
            if let Some(value) = value.filter(|v| *v > 0.) {
                draw::draw_line(
                    canvas,
                    rain.point(fraction, 0.),
                    rain.point(fraction, value),
                    RAIN,
                    (plot_width / 240.).max(0.8),
                );
            }
        }
        chance.series(canvas, &probability, CYAN);

        text(
            canvas,
            &format!("Wind ({velocity})"),
            12.,
            y + 242.,
            140.,
            CYAN,
        );
        text(canvas, "Gusts", width / 2., y + 242., 85., GOLD);
        axis(
            canvas,
            wind_plot,
            [&format!("{max_wind:.0}"), "", "0"],
            10.,
            theme.colors.drawer.muted,
        );
        wind_plot.series(canvas, &gusts, GOLD);
        wind_plot.series(canvas, &speeds, CYAN);
        for &(i, x, ts) in &samples {
            if matches!(ts.hour(), 6 | 18)
                && let Some(bearing) = field(&self.wind_direction_10m, i)
            {
                arrow(canvas, Point::new(LEFT + plot_width * x, y + 339.), bearing);
            }
        }

        text(canvas, "UV Index", 12., y + 354., 120., UV);
        text(canvas, "US AQI · CAMS", 12., y + 458., 165., AQI);
        for (plot, data, top, color) in [(uv_plot, &uv, uv_top, UV), (aqi_plot, &aqi, aqi_top, AQI)]
        {
            axis(
                canvas,
                plot,
                [&format!("{top:.0}"), "", "0"],
                10.,
                theme.colors.drawer.muted,
            );
            if data.bounds().next().is_none() {
                text(
                    canvas,
                    "No forecast available",
                    LEFT + 5.,
                    plot.rect.y + 22.,
                    plot_width - 10.,
                    theme.colors.drawer.muted,
                );
            } else {
                plot.series(canvas, data, color);
            }
        }
        text(
            canvas,
            "AQI ends where model data stops.",
            12.,
            y + 544.,
            width - 24.,
            theme.colors.drawer.muted,
        );

        let Some(x) = hover.filter(|x| *x >= LEFT && *x <= width - RIGHT) else {
            text(
                canvas,
                "Hover over the charts for hourly values.",
                12.,
                y + 577.,
                width - 24.,
                theme.colors.drawer.muted,
            );
            return;
        };
        let fraction = (x - LEFT) / plot_width;
        let Some(&(i, x, ts)) = samples
            .iter()
            .min_by(|a, b| (a.1 - fraction).abs().total_cmp(&(b.1 - fraction).abs()))
        else {
            return;
        };
        for p in [temperature, rain, wind_plot, uv_plot, aqi_plot] {
            draw::draw_line(
                canvas,
                p.point(x, p.min),
                p.point(x, p.max),
                theme.colors.drawer.muted,
                1.,
            );
        }
        let number = |f, transform: Convert, suffix: &str, decimals| {
            field(f, i).map_or_else(
                || "–".into(),
                |v| format!("{:.*}{suffix}", decimals, transform(v)),
            )
        };
        let dir = field(&self.wind_direction_10m, i).map_or("–", compass);
        text(
            canvas,
            &format!("{}", ts.format("%a %b %e · %H:%M")),
            12.,
            y + 565.,
            width - 24.,
            theme.colors.drawer.foreground,
        );
        text(
            canvas,
            &format!(
                "Temp {}  ·  Dew {}",
                number(&self.temperature_2m, temp, degree, 0),
                number(&self.dew_point_2m, temp, degree, 0)
            ),
            12.,
            y + 581.,
            width - 24.,
            GOLD,
        );
        text(
            canvas,
            &format!(
                "Precip {}  ·  Chance {}",
                number(&self.precipitation, amount, depth, 2),
                number(&self.precipitation_probability, |v| v, "%", 0)
            ),
            12.,
            y + 597.,
            width - 24.,
            CYAN,
        );
        text(
            canvas,
            &format!(
                "Wind {dir} {}  ·  Gust {}  ·  UVI {}  ·  AQI {}",
                number(&self.wind_speed_10m, wind, velocity, 0),
                number(&self.wind_gusts_10m, wind, velocity, 0),
                index_text(field(&self.uv_index, i), 1),
                index_text(field(&air_field, i), 0)
            ),
            12.,
            y + 613.,
            width - 24.,
            theme.colors.drawer.foreground,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn incomplete_provider_arrays_keep_missing_data_missing() {
        let response: Forecast = serde_json::from_str(r#"{"time":["2026-12-09T00:00","2026-12-09T01:00"],"temperature_2m":[null,-3.5],"precipitation":[0.0]}"#).unwrap();
        assert!(response.available());
        assert_eq!(field(&response.temperature_2m, 0), None);
        assert_eq!(field(&response.temperature_2m, 1), Some(-3.5));
        assert_eq!(field(&response.precipitation, 0), Some(0.));
        assert_eq!(field(&response.precipitation, 1), None);
        assert_eq!(field(&response.wind_speed_10m, 0), None);
    }

    #[test]
    fn air_aligns_by_local_hour_with_missing_tail_and_nulls() {
        let air: AirQuality = serde_json::from_str(r#"{"current":{"us_aqi":25},"hourly":{"time":["2026-12-09T01:00","2026-12-09T02:00"],"us_aqi":[33,null]}}"#).unwrap();
        let times = [
            "2026-12-09T00:00",
            "2026-12-09T01:00",
            "2026-12-09T02:00",
            "2026-12-19T00:00",
        ]
        .map(str::to_string);
        assert_eq!(air.current(), Some(25.));
        assert_eq!(air.aligned(&times), vec![None, Some(33.), None, None]);
        assert_eq!(index_text(Some(0.), 1), "0.0");
        assert_eq!(index_text(Some(-1.), 0), "–");
    }

    #[test]
    fn names_meteorological_directions_including_north_wrap() {
        assert_eq!(compass(359.), "N");
        assert_eq!(compass(90.), "E");
        assert_eq!(compass(225.), "SW");
    }
}

//! One weather response shared by Vexa's SpaceTime displays on all outputs.
#[path = "spacetime_forecast.rs"]
mod forecast;
use forecast::Forecast;
use hyprdeck_core::{MouseButton, PopupEventResult};

pub(crate) const SUMMARY: f32 = 92.;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use hyprdeck_core::{
    EventResult, InputEvent, ModuleConfigSchema, PanelModule, Pixmap, Point, PopupContent, Rect,
    Size, ThemeContext, UpdateContext,
};
use serde::Deserialize;

use crate::{
    lunar::{LunarConfig, Observer},
    render_utils as draw, time_details,
    weather::{TemperatureUnit, WeatherConfig, WeatherModule},
};

#[derive(Clone, Copy, Debug, PartialEq)]
struct Key(i32, i32);

impl Key {
    fn from_observer(place: &Observer) -> Option<Self> {
        let (lat, lon) = place.coordinates()?;
        Some(Self(
            (lat * 100.).round() as i32,
            (lon * 100.).round() as i32,
        ))
    }
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq)]
struct Conditions {
    temperature_2m: f64,
    weather_code: u8,
    is_day: u8,
    apparent_temperature: Option<f64>,
    relative_humidity_2m: Option<f64>,
    wind_speed_10m: Option<f64>,
    uv_index: Option<f32>,
}

#[derive(Debug, Deserialize, PartialEq)]
struct Response {
    current: Conditions,
    #[serde(default)]
    hourly: Option<Forecast>,
    #[serde(skip)]
    air: Option<forecast::AirQuality>,
}

#[derive(Default)]
struct Cache {
    selected: Option<Key>,
    pending: bool,
    next: Option<Instant>,
    result: Option<Arc<Response>>,
    failed: bool,
}

static WEATHER: Mutex<Cache> = Mutex::new(Cache {
    selected: None,
    pending: false,
    next: None,
    result: None,
    failed: false,
});

#[derive(Clone, Debug, Default)]
enum State {
    #[default]
    NoLocation,
    Loading,
    Unavailable,
    Ready(Arc<Response>, bool),
}

impl PartialEq for State {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Ready(a, stale_a), Self::Ready(b, stale_b)) => {
                Arc::ptr_eq(a, b) && stale_a == stale_b
            }
            _ => std::mem::discriminant(self) == std::mem::discriminant(other),
        }
    }
}

fn query(place: &Observer, interval: u64) -> State {
    let Some(key) = Key::from_observer(place) else {
        return State::NoLocation;
    };
    let Ok(mut cache) = WEATHER.lock() else {
        return State::Unavailable;
    };
    if cache.selected != Some(key) {
        let pending = cache.pending;
        *cache = Cache {
            selected: Some(key),
            pending,
            ..Default::default()
        };
    }
    if !cache.pending
        && cache.next.is_none_or(|next| Instant::now() >= next)
        && let Ok(runtime) = tokio::runtime::Handle::try_current()
    {
        cache.pending = true;
        runtime.spawn(async move {
            let result = fetch(key).await;
            if let Ok(mut cache) = WEATHER.lock() {
                cache.pending = false;
                if cache.selected == Some(key) {
                    cache.failed = result.is_err();
                    if let Ok(value) = result {
                        cache.result = Some(Arc::new(value));
                    }
                    let delay = if cache.failed {
                        2
                    } else {
                        interval.clamp(5, 120)
                    };
                    cache.next = Some(Instant::now() + Duration::from_secs(delay * 60));
                }
            }
        });
    }
    match (cache.result.as_ref(), cache.failed) {
        (Some(value), failed) => State::Ready(value.clone(), failed),
        (None, true) => State::Unavailable,
        _ => State::Loading,
    }
}

fn request_url(key: Key) -> String {
    format!(
        "https://api.open-meteo.com/v1/forecast?latitude={:.2}&longitude={:.2}&current=temperature_2m,weather_code,is_day,apparent_temperature,relative_humidity_2m,wind_speed_10m,uv_index&forecast_days=10&timezone=auto&hourly=temperature_2m,dew_point_2m,precipitation,precipitation_probability,wind_speed_10m,wind_gusts_10m,wind_direction_10m,uv_index",
        key.0 as f64 / 100.,
        key.1 as f64 / 100.
    )
}

async fn fetch(key: Key) -> Result<Response, reqwest::Error> {
    static CLIENT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    let client = CLIENT.get_or_init(reqwest::Client::new);
    let weather = async {
        client
            .get(request_url(key))
            .timeout(Duration::from_secs(8))
            .send()
            .await?
            .error_for_status()?
            .json::<Response>()
            .await
    };
    let air = async {
        client
            .get(air_url(key))
            .timeout(Duration::from_secs(5))
            .send()
            .await?
            .error_for_status()?
            .json::<forecast::AirQuality>()
            .await
    };
    let (weather, air) = tokio::join!(weather, air);
    let mut result = weather?;
    result.air = air.ok();
    Ok(result)
}

fn air_url(key: Key) -> String {
    format!(
        "https://air-quality-api.open-meteo.com/v1/air-quality?latitude={:.2}&longitude={:.2}&current=us_aqi&hourly=us_aqi&forecast_days=7&timezone=auto",
        key.0 as f64 / 100.,
        key.1 as f64 / 100.
    )
}

fn index_label(name: &str, reading: Option<f32>, decimals: usize) -> String {
    format!("{name} {}", forecast::index_text(reading, decimals))
}

fn name(code: u8, day: bool) -> &'static str {
    match code {
        0 if day => "Sunny",
        0 => "Clear night",
        1 | 2 => "Partly cloudy",
        3 => "Cloudy",
        45 | 48 => "Fog",
        51 | 53 | 55 => "Drizzle",
        56 | 57 | 66 | 67 => "Freezing precipitation",
        61 | 63 | 65 | 80..=82 => "Rain",
        71 | 73 | 75 | 77 | 85 | 86 => "Snow",
        95 | 96 | 99 => "Thunderstorm",
        _ => "Unknown conditions",
    }
}

fn icon(canvas: &mut Pixmap, x: f32, y: f32, size: f32, data: &State, ink: [u8; 4]) {
    let p = |x0, y0| Point::new(x + x0 * size / 20., y + y0 * size / 20.);
    let dim = |n| n * size / 20.;
    let line =
        |c: &mut Pixmap, x1, y1, x2, y2| draw::draw_line(c, p(x1, y1), p(x2, y2), ink, dim(1.45));
    let (code, day) = match data {
        State::Ready(c, _) => (c.current.weather_code, c.current.is_day == 1),
        _ => {
            line(canvas, 6., 10., 14., 10.);
            return;
        }
    };
    if code == 0 && day {
        draw::fill_circle(canvas, p(10., 10.), dim(4.), ink);
        for i in 0..8 {
            let (s, c) = (i as f32 * std::f32::consts::FRAC_PI_4).sin_cos();
            line(
                canvas,
                10. + 6. * c,
                10. + 6. * s,
                10. + 8.6 * c,
                10. + 8.6 * s,
            );
        }
    } else if code == 0 {
        draw::draw_moon_phase(canvas, Rect::new(x, y, size, size), 0.27, ink, [0, 0, 0, 0]);
    } else if matches!(code, 71 | 73 | 75 | 77 | 85 | 86) {
        line(canvas, 10., 2., 10., 18.);
        line(canvas, 3., 6., 17., 14.);
        line(canvas, 3., 14., 17., 6.);
        draw::fill_circle(canvas, p(10., 10.), dim(2.), ink);
    } else if matches!(code, 45 | 48) {
        for r in 0..3 {
            line(
                canvas,
                2. + r as f32,
                6. + 4. * r as f32,
                18. - r as f32,
                6. + 4. * r as f32,
            );
        }
    } else {
        if matches!(code, 1 | 2) {
            draw::fill_circle(canvas, p(6., 6.), dim(4.), ink);
        }
        draw::fill_circle(canvas, p(6., 10.), dim(3.2), ink);
        draw::fill_circle(canvas, p(10.5, 7.4), dim(4.5), ink);
        draw::fill_circle(canvas, p(15., 10.), dim(3.2), ink);
        draw::fill_rounded_rect(
            canvas,
            Rect::new(p(3., 9.).x, p(3., 9.).y, dim(15.), dim(4.5)),
            ink,
            dim(2.),
        );
        if matches!(code, 95 | 96 | 99) {
            line(canvas, 11., 12., 8., 16.);
            line(canvas, 8., 16., 12., 16.);
            line(canvas, 12., 16., 9., 19.);
        } else if (51..=67).contains(&code) || (80..=82).contains(&code) {
            for x in [5., 10., 15.] {
                line(canvas, x, 15., x - 1.5, 18.);
            }
        }
    }
}

pub(crate) struct WeatherWidget {
    config: Arc<WeatherConfig>,
    location: Arc<LunarConfig>,
    state: State,
}
impl WeatherWidget {
    pub(crate) fn new(config: WeatherConfig, location: LunarConfig) -> Self {
        Self {
            config: Arc::new(config),
            location: Arc::new(location),
            state: State::default(),
        }
    }

    fn readout(&self) -> String {
        match &self.state {
            State::Ready(data, _) => temp(data.current.temperature_2m, &self.config.unit),
            _ => "–".to_string(),
        }
    }

    fn reserve(&self, theme: &ThemeContext, label: &str) -> f32 {
        let (font, size) = draw::top_bar_readout_font(theme);
        let sample = match self.config.unit {
            TemperatureUnit::Celsius => "-88°C",
            TemperatureUnit::Fahrenheit => "-88°F",
        };
        draw::measure_text_line(sample, font, size)
            .max(draw::measure_text_line(label, font, size))
            .ceil()
            + 4.
    }

    fn gap(theme: &ThemeContext) -> f32 {
        (theme.icon_slot_size * 0.08).round().max(2.)
    }
}
impl PanelModule for WeatherWidget {
    fn id(&self) -> &str {
        "weather"
    }
    fn desired_size(&self, theme: &ThemeContext) -> Size {
        let h = theme.icon_slot_size;
        Size::new(
            h + Self::gap(theme) + self.reserve(theme, &self.readout()),
            h,
        )
    }
    fn update(&mut self, _: &UpdateContext<'_>) -> bool {
        let place = time_details::selected_observer(&self.location);
        let next = query(&place, self.config.refresh_minutes);
        let changed = next != self.state;
        self.state = next;
        changed
    }
    fn render(&self, canvas: &mut Pixmap, theme: &ThemeContext, b: Rect) {
        let slot = Rect::new(b.x, b.y, theme.icon_slot_size.min(b.width), b.height);
        let glyph = draw::top_bar_glyph(slot, theme);
        // Weather art uses 17/20 of its viewbox; normalize painted height.
        let box_size = (glyph.height * 20. / 17.).min(slot.width.min(slot.height));
        let center = glyph.center();
        icon(
            canvas,
            center.x - box_size / 2.,
            center.y - box_size / 2.,
            box_size,
            &self.state,
            theme.colors.foreground,
        );
        let x = slot.x + slot.width + Self::gap(theme);
        let remaining = (b.x + b.width - x).max(1.);
        let (font, font_size) = draw::top_bar_readout_font(theme);
        // Use the shaped label we measured, not the generic ellipsis helper
        // (its character-width estimate truncates narrow fonts prematurely).
        draw::draw_text_centered(
            canvas,
            &self.readout(),
            Rect::new(x, b.y, remaining, b.height),
            font,
            font_size,
            theme.colors.drawer.emphasis,
        );
    }
    fn handle_event(&mut self, _: &InputEvent, _: Rect) -> EventResult {
        EventResult::Ignored
    }
    fn has_popup(&self) -> bool {
        true
    }
    fn popup_content(&self) -> Option<Box<dyn PopupContent>> {
        Some(Box::new(WeatherCard {
            group: time_details::drawer_observer(),
            location: self.location.clone(),
            config: self.config.clone(),
            label: String::new(),
            state: self.state.clone(),
            expanded: false,
            hover: None,
        }))
    }
    fn config_schema(&self) -> ModuleConfigSchema {
        WeatherModule::new(WeatherConfig {
            location: Some("0,0".into()),
            ..Default::default()
        })
        .config_schema()
    }
}

fn temp(celsius: f64, unit: &TemperatureUnit) -> String {
    match unit {
        TemperatureUnit::Celsius => format!("{celsius:.0}°C"),
        TemperatureUnit::Fahrenheit => format!("{:.0}°F", celsius * 1.8 + 32.),
    }
}

struct WeatherCard {
    group: Option<Arc<time_details::GroupObserver>>,
    location: Arc<LunarConfig>,
    config: Arc<WeatherConfig>,
    label: String,
    state: State,
    expanded: bool,
    hover: Option<f32>,
}
impl PopupContent for WeatherCard {
    fn desired_size(&self, _: &ThemeContext) -> Size {
        Size::new(
            350.,
            SUMMARY + if self.expanded { forecast::HEIGHT } else { 0. },
        )
    }
    fn render(&self, canvas: &mut Pixmap, theme: &ThemeContext, b: Rect) {
        let font = &theme.fonts.family;
        let ink = theme.colors.drawer.foreground;
        let accent = theme.colors.drawer.emphasis;
        let text = |canvas: &mut Pixmap, s: &str, x, y, w, h, sz, col| {
            draw::draw_text_ellipsis(canvas, s, Rect::new(x, y, w, h), font, sz, col);
        };
        text(canvas, "Weather", 12., 3., 100., 22., 15., accent);
        use time_details::{WeatherFocus, draw_focus};
        let focus = self
            .group
            .as_ref()
            .map(|g| g.focus.weather)
            .unwrap_or_default();
        let attribution = "Source: Open-Meteo";
        let metric = match (focus, &self.state) {
            (WeatherFocus::Source, _) => attribution.to_owned(),
            (WeatherFocus::Temperature, State::Ready(data, _)) => {
                temp(data.current.temperature_2m, &self.config.unit)
            }
            (WeatherFocus::Conditions, State::Ready(data, _)) => {
                name(data.current.weather_code, data.current.is_day == 1).to_owned()
            }
            _ => String::new(),
        };
        draw_focus(
            canvas,
            theme,
            Rect::new(b.x + 104., b.y + 3., (b.width - 114.).max(0.), 22.),
            &metric,
            theme.colors.drawer.muted,
        );
        if focus != WeatherFocus::Source {
            draw_focus(
                canvas,
                theme,
                Rect::new(b.x + 133., b.y + 73., (b.width - 145.).max(0.), 16.),
                attribution,
                theme.colors.drawer.muted,
            );
        }
        icon(canvas, 12., 38., 29., &self.state, accent);
        let (head, detail) = match &self.state {
            State::Ready(data, stale) => {
                let c = data.current;
                let temp = |c| temp(c, &self.config.unit);
                let mut info = Vec::new();
                if let Some(t) = c.apparent_temperature {
                    info.push(format!("Feels {}", temp(t)));
                }
                if let Some(h) = c.relative_humidity_2m {
                    info.push(format!("Humidity {h:.0}%"));
                }
                if let Some(w) = c.wind_speed_10m {
                    info.push(match self.config.unit {
                        TemperatureUnit::Fahrenheit => format!("Wind {:.0} mph", w / 1.609344),
                        _ => format!("Wind {w:.0} km/h"),
                    });
                }
                if *stale {
                    info.insert(0, "Last known".into());
                }
                (
                    format!(
                        "{}   {}",
                        temp(c.temperature_2m),
                        name(c.weather_code, c.is_day == 1)
                    ),
                    info.join("  ·  "),
                )
            }
            State::Loading => ("Loading conditions…".into(), String::new()),
            State::Unavailable => (
                "Weather unavailable".into(),
                "Will retry automatically".into(),
            ),
            State::NoLocation => ("Choose a SpaceTime location".into(), String::new()),
        };
        let (aqi, uv) = match &self.state {
            State::Ready(data, _) => (
                data.air.as_ref().and_then(forecast::AirQuality::current),
                data.current.uv_index,
            ),
            _ => (None, None),
        };
        let aqi = index_label("AQI", aqi, 0);
        let right = b.width - 12.;
        // A numeric reading is not optional prose. Give its shaped text enough
        // space and never feed it through the approximate ellipsis renderer.
        let aqi_width = draw::measure_text_line(&aqi, font, 16.).ceil() + 8.;
        let aqi_x = (right - aqi_width).max(53.);
        text(
            canvas,
            &head,
            53.,
            29.,
            (aqi_x - 62.).max(1.),
            27.,
            17.,
            ink,
        );
        draw::draw_text_centered(
            canvas,
            &aqi,
            Rect::new(aqi_x, 29., aqi_width, 27.),
            font,
            16.,
            accent,
        );

        let uv = index_label("UVI", uv, 1);
        let width = (right - 53.).max(1.);
        let mut parts = detail
            .split("  ·  ")
            .filter(|p| !p.is_empty())
            .collect::<Vec<_>>();
        let details = loop {
            let line = if parts.is_empty() {
                uv.clone()
            } else {
                format!("{}  ·  {uv}", parts.join("  ·  "))
            };
            // Leave shaping slack and keep the requested UVI suffix visible on narrow drawers.
            if parts.is_empty() || draw::measure_text_line(&line, font, 11.) * 1.15 + 5. <= width {
                break line;
            }
            parts.pop();
        };
        text(canvas, &details, 53., 56., width, 23., 11., ink);
        let cap = if self.expanded {
            "10-day forecast  −"
        } else {
            "10-day forecast  +"
        };
        text(
            canvas,
            cap,
            12.,
            73.,
            (b.width - 24.).max(1.),
            16.,
            11.,
            accent,
        );
        if self.expanded {
            if let State::Ready(data, _) = &self.state
                && let Some(hourly) = data.hourly.as_ref().filter(|h| h.available())
            {
                hourly.render(
                    canvas,
                    theme,
                    b.width,
                    SUMMARY,
                    &self.config.unit,
                    (self.hover, data.air.as_ref()),
                );
            } else {
                let message = if self.state == State::Loading {
                    "Loading forecast…"
                } else {
                    "Forecast unavailable"
                };
                text(
                    canvas,
                    message,
                    12.,
                    SUMMARY + 10.,
                    (b.width - 24.).max(1.),
                    24.,
                    13.,
                    ink,
                );
            }
        }
    }
    fn handle_event(&mut self, event: &InputEvent, _: Rect) -> PopupEventResult {
        match *event {
            InputEvent::MouseRelease {
                y,
                button: MouseButton::Left,
                ..
            } if !self.expanded || y < SUMMARY => {
                self.expanded = !self.expanded;
                self.hover = None;
                PopupEventResult::Handled
            }
            InputEvent::KeyPress {
                key: 0xff0d | 0x20, ..
            } => {
                self.expanded = !self.expanded;
                self.hover = None;
                PopupEventResult::Handled
            }
            InputEvent::MouseMove { x, y } if self.expanded => {
                let old = self.hover;
                self.hover = (y >= SUMMARY).then_some(x);
                if old == self.hover {
                    PopupEventResult::Ignored
                } else {
                    PopupEventResult::Handled
                }
            }
            _ => PopupEventResult::Ignored,
        }
    }

    fn pointer_left(&mut self) -> bool {
        self.hover.take().is_some()
    }

    fn update(&mut self) -> bool {
        let place = self
            .group
            .as_ref()
            .and_then(|g| g.snapshot())
            .map(|(place, _)| place)
            .unwrap_or_else(|| time_details::selected_observer(&self.location));
        let state = query(&place, self.config.refresh_minutes);
        let changed = self.label != place.label || self.state != state;
        if self.label != place.label {
            self.hover = None;
        }
        self.label = place.label;
        self.state = state;
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn resolves_shared_coordinates_and_encodes_only_rounded_location() {
        let place = Observer::from_config(&LunarConfig {
            latitude: Some(43.16743),
            longitude: Some(-77.60421),
            observer_name: Some("Private label".into()),
            ..Default::default()
        });
        let url = request_url(Key::from_observer(&place).unwrap());
        assert!(url.contains("latitude=43.17&longitude=-77.60"));
        assert!(!url.contains("Private"));
        assert!(url.contains("uv_index"));
        let air = air_url(Key::from_observer(&place).unwrap());
        assert!(air.contains("latitude=43.17&longitude=-77.60"));
        assert!(air.contains("current=us_aqi&hourly=us_aqi"));
        assert!(!air.contains("Private"));
        assert_eq!(index_label("AQI", Some(25.), 0), "AQI 25");
        assert_eq!(index_label("UVI", Some(0.), 1), "UVI 0.0");
        assert_eq!(index_label("UVI", Some(f32::NAN), 1), "UVI –");
    }
    #[test]
    fn complete_aqi_reading_renders_in_both_views_at_native_scales() {
        for font in ["InconsolataGo Nerd Font", "Cantarell"] {
            let mut theme = crate::lunar::tests::test_theme();
            theme.fonts.family = font.into();
            for measure in [Some(8.), Some(25.), Some(500.), None] {
                let aqi = index_label("AQI", measure, 0);
                let card = |expanded| WeatherCard {
                    group: None,
                    location: Arc::new(LunarConfig::default()),
                    config: Arc::new(WeatherConfig::default()),
                    label: "Rochester".into(),
                    state: State::Ready(
                        Arc::new(Response {
                            current: Conditions {
                                temperature_2m: -10.,
                                weather_code: 97,
                                is_day: 1,
                                apparent_temperature: None,
                                relative_humidity_2m: None,
                                wind_speed_10m: None,
                                uv_index: Some(2.5),
                            },
                            hourly: None,
                            air: Some(
                                serde_json::from_value(
                                    serde_json::json!({"current":{"us_aqi":measure}}),
                                )
                                .unwrap(),
                            ),
                        }),
                        false,
                    ),
                    expanded,
                    hover: None,
                };
                for width in [280u32, 376] {
                    let exact_width = draw::measure_text_line(&aqi, font, 16.).ceil() + 8.;
                    let right = width as f32 - 12.;
                    let center = right - exact_width / 2.;
                    for scale in [1u32, 2] {
                        let mut expected = Pixmap::new(width * scale, 120 * scale).unwrap();
                        hyprdeck_core::popup::with_scale(scale as f32, || {
                            draw::draw_text_centered(
                                &mut expected,
                                &aqi,
                                Rect::new(center - 100., 29., 200., 27.),
                                font,
                                16.,
                                theme.colors.drawer.emphasis,
                            );
                        });
                        let area = (
                            (width as f32 - 12. - exact_width).floor() as usize * scale as usize,
                            (width - 12) as usize * scale as usize,
                        );
                        for expanded in [false, true] {
                            let mut actual = Pixmap::new(width * scale, 120 * scale).unwrap();
                            hyprdeck_core::popup::with_scale(scale as f32, || {
                                card(expanded).render(
                                    &mut actual,
                                    &theme,
                                    Rect::new(0., 0., width as f32, 120.),
                                );
                            });
                            let mut visible = 0;
                            for y in 29 * scale as usize..56 * scale as usize {
                                let stride = width as usize * scale as usize;
                                let a = &actual.pixels()[y * stride + area.0..y * stride + area.1];
                                let e =
                                    &expected.pixels()[y * stride + area.0..y * stride + area.1];
                                assert_eq!(
                                    a, e,
                                    "full label {aqi}, {font}, width {width}, scale {scale}, expanded {expanded}"
                                );
                                visible += e.iter().filter(|p| p.alpha() > 0).count();
                            }
                            assert!(visible > 8);
                        }
                    }
                }
            }
        }
    }
    #[test]
    fn configured_weather_focus_retains_provider_attribution() {
        use time_details::{FocusConfig, GroupObserver, WeatherFocus};
        let theme = crate::lunar::tests::test_theme();
        let render = |focus, scale: u32, expanded| {
            let card = WeatherCard {
                group: Some(Arc::new(GroupObserver::testing_focus(FocusConfig {
                    weather: focus,
                    ..Default::default()
                }))),
                location: Arc::new(LunarConfig::default()),
                config: Arc::new(WeatherConfig::default()),
                label: "Rochester".into(),
                state: State::Ready(
                    Arc::new(Response {
                        current: Conditions {
                            temperature_2m: 6.,
                            weather_code: 73,
                            is_day: 1,
                            apparent_temperature: None,
                            relative_humidity_2m: None,
                            wind_speed_10m: None,
                            uv_index: Some(0.0),
                        },
                        hourly: None,
                        air: None,
                    }),
                    false,
                ),
                expanded,
                hover: None,
            };
            let mut pix = Pixmap::new(376 * scale, 320 * scale).unwrap();
            hyprdeck_core::popup::with_scale(scale as f32, || {
                card.render(&mut pix, &theme, Rect::new(0., 0., 376., 320.))
            });
            pix
        };
        let crop = |pix: &Pixmap, scale: usize, y: usize| {
            (y * scale..(y + 17) * scale)
                .flat_map(|row| {
                    let start = row * pix.width() as usize + 245 * scale;
                    let end = (row + 1) * pix.width() as usize;
                    &pix.data()[start * 4..end * 4]
                })
                .copied()
                .collect::<Vec<_>>()
        };
        for scale in [1, 2] {
            for expanded in [false, true] {
                let temp = render(WeatherFocus::Temperature, scale, expanded);
                let conditions = render(WeatherFocus::Conditions, scale, expanded);
                let source = render(WeatherFocus::Source, scale, expanded);
                let none = render(WeatherFocus::None, scale, expanded);
                let n = scale as usize;
                assert_ne!(crop(&temp, n, 4), crop(&conditions, n, 4));
                assert_ne!(crop(&temp, n, 4), crop(&source, n, 4));
                assert_ne!(crop(&temp, n, 73), crop(&source, n, 73));
                assert_eq!(crop(&temp, n, 73), crop(&none, n, 73));
            }
        }
    }

    #[test]
    fn whole_temperature_fits_with_matching_readout_metrics_at_native_scales() {
        use hyprdeck_core::popup::with_scale;
        for height in [26., 34., 44.] {
            for unit in [TemperatureUnit::Fahrenheit, TemperatureUnit::Celsius] {
                let theme = ThemeContext {
                    icon_slot_size: height,
                    icon_padding: 2.,
                    fonts: hyprdeck_core::panel::FontConfig {
                        family: "InconsolataGo Nerd Font".into(),
                        size: 11.,
                        bold_family: None,
                        mono_family: None,
                    },
                    colors: hyprdeck_core::panel::ColorPalette {
                        drawer: Default::default(),
                        background: [30, 30, 30, 255],
                        foreground: [255; 4],
                        accent: [68, 228, 255, 255],
                        urgent: [220, 0, 0, 255],
                        separator: [80, 80, 80, 255],
                    },
                    padding: Default::default(),
                    border_radius: 0.,
                    opacity: 1.,
                    verbose_text_padding: 3.,
                    module_styles: Default::default(),
                };
                let mut widget = WeatherWidget::new(
                    WeatherConfig {
                        unit,
                        ..Default::default()
                    },
                    LunarConfig::default(),
                );
                for degrees in [-74., -40., 0., 49.] {
                    widget.state = State::Ready(
                        Arc::new(Response {
                            current: Conditions {
                                temperature_2m: degrees,
                                weather_code: 73,
                                is_day: 1,
                                apparent_temperature: None,
                                relative_humidity_2m: None,
                                wind_speed_10m: None,
                                uv_index: Some(0.0),
                            },
                            hourly: None,
                            air: None,
                        }),
                        false,
                    );
                    let bounds = widget.desired_size(&theme);
                    let x = height + WeatherWidget::gap(&theme);
                    let label = widget.readout();
                    let (face, size) = draw::top_bar_readout_font(&theme);
                    assert_eq!(bounds.height, height);
                    assert!(bounds.width - x >= draw::measure_text_line(&label, face, size) + 3.);
                    for scale in [1u32, 2] {
                        let mut actual =
                            Pixmap::new(bounds.width.ceil() as u32 * scale, height as u32 * scale)
                                .unwrap();
                        let mut expected = actual.clone();
                        let reading = Rect::new(x, 0., bounds.width - x, height);
                        with_scale(scale as f32, || {
                            widget.render(
                                &mut actual,
                                &theme,
                                Rect::new(0., 0., bounds.width, height),
                            );
                            draw::draw_text_centered(
                                &mut expected,
                                &label,
                                reading,
                                face,
                                size,
                                theme.colors.drawer.emphasis,
                            );
                        });
                        let cut = x.ceil() as usize * scale as usize;
                        let row = actual.width() as usize;
                        assert!(expected.pixels().iter().any(|p| p.alpha() > 0));
                        for (a, e) in actual
                            .pixels()
                            .chunks_exact(row)
                            .zip(expected.pixels().chunks_exact(row))
                        {
                            assert_eq!(
                                &a[cut..],
                                &e[cut..],
                                "the complete temperature, including units, renders at {height}px/{scale}×"
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn missing_conditions_are_not_sunny_zero_degrees() {
        assert!(serde_json::from_str::<Response>(r#"{"current":{}}"#).is_err());
        assert_eq!(name(0, true), "Sunny");
        assert_eq!(name(0, false), "Clear night");
        assert_eq!(name(3, true), "Cloudy");
        assert_eq!(name(73, true), "Snow");
    }
}

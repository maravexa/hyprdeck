//! Lunar phase display module.
//!
//! Earth’s Moon uses the same offline ephemeris as the sky card, updated once
//! per minute. Other moons use a daily synodic-period approximation.
//!
//! By default the phase is rendered as a canvas-drawn disc with a terminator
//! curve (`render_utils::draw_moon_phase`).  The `render_mode` config key
//! selects alternative representations: `emoji` (Unicode moon-phase emoji,
//! 🌑 … 🌕) or `ascii` (scalable Unicode geometric symbols).  `icons`
//! (pre-rendered theme icon sets) is reserved and currently falls back to
//! canvas.

mod local_sky;
mod observer;
mod picker;
mod places;

use chrono::NaiveDate;
use serde::Deserialize;

// ── Orbital mechanics (built-in approximation) ────────────────────────────────

/// A celestial body whose phase we can approximate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Body {
    Luna,
    Phobos,
    Deimos,
    Io,
    Europa,
    Ganymede,
    Titan,
    Triton,
}

impl Body {
    pub fn parse(s: &str) -> Option<Body> {
        match s.to_lowercase().as_str() {
            "luna" | "moon" => Some(Body::Luna),
            "phobos" => Some(Body::Phobos),
            "deimos" => Some(Body::Deimos),
            "io" => Some(Body::Io),
            "europa" => Some(Body::Europa),
            "ganymede" => Some(Body::Ganymede),
            "titan" => Some(Body::Titan),
            "triton" => Some(Body::Triton),
            _ => None,
        }
    }

    fn orbital_period(self) -> f64 {
        match self {
            Body::Luna => 29.530_59,
            Body::Phobos => 0.318_91,
            Body::Deimos => 1.262_44,
            Body::Io => 1.769_14,
            Body::Europa => 3.551_82,
            Body::Ganymede => 7.154_55,
            Body::Titan => 15.945_42,
            Body::Triton => 5.876_85,
        }
    }

    fn reference_new_moon(self) -> NaiveDate {
        match self {
            Body::Luna => NaiveDate::from_ymd_opt(2000, 1, 6).unwrap(),
            _ => NaiveDate::from_ymd_opt(2000, 1, 1).unwrap(),
        }
    }

    fn retrograde(self) -> bool {
        matches!(self, Body::Triton)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PhaseName {
    NewMoon,
    WaxingCrescent,
    FirstQuarter,
    WaxingGibbous,
    FullMoon,
    WaningGibbous,
    LastQuarter,
    WaningCrescent,
}

impl PhaseName {
    fn label(self) -> &'static str {
        match self {
            PhaseName::NewMoon => "New Moon",
            PhaseName::WaxingCrescent => "Waxing Crescent",
            PhaseName::FirstQuarter => "First Quarter",
            PhaseName::WaxingGibbous => "Waxing Gibbous",
            PhaseName::FullMoon => "Full Moon",
            PhaseName::WaningGibbous => "Waning Gibbous",
            PhaseName::LastQuarter => "Last Quarter",
            PhaseName::WaningCrescent => "Waning Crescent",
        }
    }

    fn emoji(self) -> &'static str {
        match self {
            PhaseName::NewMoon => "🌑",
            PhaseName::WaxingCrescent => "🌒",
            PhaseName::FirstQuarter => "🌓",
            PhaseName::WaxingGibbous => "🌔",
            PhaseName::FullMoon => "🌕",
            PhaseName::WaningGibbous => "🌖",
            PhaseName::LastQuarter => "🌗",
            PhaseName::WaningCrescent => "🌘",
        }
    }
}

fn phase_angle(body: Body, target: NaiveDate) -> f64 {
    let days = (target - body.reference_new_moon()).num_days() as f64;
    let raw = days.rem_euclid(body.orbital_period()) / body.orbital_period();
    if body.retrograde() {
        (1.0 - raw).rem_euclid(1.0)
    } else {
        raw
    }
}

fn phase_name_for_angle(angle: f64) -> PhaseName {
    let a = angle.rem_euclid(1.0);
    if !(0.03..0.97).contains(&a) {
        PhaseName::NewMoon
    } else if a < 0.22 {
        PhaseName::WaxingCrescent
    } else if a < 0.28 {
        PhaseName::FirstQuarter
    } else if a < 0.47 {
        PhaseName::WaxingGibbous
    } else if a < 0.53 {
        PhaseName::FullMoon
    } else if a < 0.72 {
        PhaseName::WaningGibbous
    } else if a < 0.78 {
        PhaseName::LastQuarter
    } else {
        PhaseName::WaningCrescent
    }
}

use hyprdeck_core::{
    Color, ConfigField, ConfigFieldType, DisplayMode, EventResult, InputEvent, ModuleConfigSchema,
    PanelModule, Pixmap, PopupContent, PopupEventResult, Rect, Size, ThemeContext, UpdateContext,
};

use crate::render_utils;

// ── Config ────────────────────────────────────────────────────────────────────

/// How the moon phase icon is rendered.
///
/// `Icons` is reserved for future theme-driven icon sets (themes have no
/// asset-path schema yet); selecting it logs a warning at module creation
/// and renders as `Canvas`.
#[derive(Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum LunarRenderMode {
    /// tiny-skia drawn disc with terminator curve (default, always works).
    #[default]
    Canvas,
    /// Pre-rendered icon set from the theme (reserved; falls back to Canvas).
    Icons,
    /// Unicode moon-phase emoji (🌑 … 🌕).  Requires a color-emoji font for
    /// color output; renders the font's monochrome fallback otherwise.
    Emoji,
    /// Unicode geometric symbols (● ◐ ○ …) drawn by the regular text font,
    /// scalable to any size.
    Ascii,
}

/// Configuration for the lunar phase display module.
#[derive(Debug, Default, Deserialize)]
pub struct LunarConfig {
    /// Show the phase name as text next to the icon.
    #[serde(default)]
    pub show_label: bool,
    /// Celestial body to track.  Accepts "luna", "phobos", "deimos", "io",
    /// "europa", "ganymede", "titan", or "triton".  Defaults to "luna".
    #[serde(default = "default_body")]
    pub body: String,
    /// Calendar locale for phase names (BCP-47 tag, e.g. "en", "zh-TW").
    #[serde(default = "default_locale")]
    pub locale: String,
    /// Rendering mode for the moon icon.
    #[serde(default)]
    pub render_mode: LunarRenderMode,
    /// Layout mode: `icon` renders a square icon only; `verbose` renders the
    /// icon in the left half and the integer illumination percentage in the right
    /// half.
    #[serde(default)]
    pub display: DisplayMode,
    /// Geodetic degrees, east-positive longitude. Both must be set together.
    #[serde(default)]
    pub latitude: Option<f64>,
    #[serde(default)]
    pub longitude: Option<f64>,
    /// Optional friendly name shown in the expanded chart, never sent anywhere.
    #[serde(default)]
    pub observer_name: Option<String>,
    /// Optional local, sorted GeoNames place lookup TSV path.
    #[serde(default)]
    pub places_path: Option<String>,
}

fn default_body() -> String {
    "luna".to_owned()
}

fn default_locale() -> String {
    "en".to_owned()
}

// ── Module ────────────────────────────────────────────────────────────────────

/// Runtime state for the lunar phase display module.
pub struct LunarModule {
    config: LunarConfig,
    body: Body,
    observer_coords: Option<(f64, f64)>,
    last_minute: Option<i64>,
    above_horizon: bool,
    /// Phase angle in [0.0, 1.0) cached from the last update.
    cached_phase: f64,
    /// Human-readable phase name.
    cached_name: String,
    /// Illumination percentage (0–100), cached alongside phase.
    cached_illumination_pct: u8,
    /// Date on which the cache was last filled.
    last_date: Option<NaiveDate>,
}

impl LunarModule {
    pub fn new(config: LunarConfig) -> Self {
        if config.render_mode == LunarRenderMode::Icons {
            tracing::warn!(
                "lunar: render_mode = \"icons\" is not yet implemented; falling back to canvas"
            );
        }
        LunarModule {
            body: Self::resolve_body(&config.body),
            observer_coords: Observer::configured_coordinates(&config),
            last_minute: None,
            above_horizon: false,
            config,
            cached_phase: 0.0,
            cached_name: String::new(),
            cached_illumination_pct: 0,
            last_date: None,
        }
    }

    fn terrestrial_popup(&self, sky_body: local_sky::SkyBody, utc: i64) -> LunarPopup {
        let group = crate::time_details::drawer_observer();
        if let Some(shared) = &group {
            shared.configure(&self.config);
        }
        let observer = group.is_none().then(|| ObserverPicker::new(&self.config));
        let mut popup = LunarPopup {
            observer,
            group,
            revision: None,
            next_solar: None,
            solar_search_day: None,
            sky_body,
            track: None,
            expanded: false,
            phase_fraction: 0.5,
            illumination_fraction: 1.,
            phase_name: String::new(),
            body_name: if sky_body == local_sky::SkyBody::Moon {
                "Luna"
            } else {
                "Sol"
            }
            .into(),
        };
        popup.recompute_at(utc);
        popup
    }

    pub(crate) fn solar_popup_content(&self) -> Option<Box<dyn PopupContent>> {
        Some(Box::new(self.terrestrial_popup(
            local_sky::SkyBody::Sun,
            chrono::Utc::now().timestamp(),
        )))
    }

    fn bar_color(&self, theme: &ThemeContext) -> Color {
        if self.body != Body::Luna {
            theme.colors.foreground
        } else if self.above_horizon {
            sky_view::CYAN
        } else {
            [118, 126, 139, 255]
        }
    }

    /// Draw the moon-phase icon into `icon_rect` according to the configured
    /// render mode.
    fn draw_phase_icon(&self, canvas: &mut Pixmap, theme: &ThemeContext, icon_rect: Rect) {
        let color = self.bar_color(theme);
        match self.config.render_mode {
            // `Icons` falls back to canvas until themes can ship icon sets;
            // the fallback is announced once in `LunarModule::new`.
            LunarRenderMode::Canvas | LunarRenderMode::Icons => {
                let mut glyph_phase = self.cached_phase;
                let mut dark_color = render_utils::dim_color(theme.colors.background, 0.3);
                if self.body == Body::Luna {
                    let lit = (1. - (std::f64::consts::TAU * glyph_phase).cos()) / 2.;
                    glyph_phase = if glyph_phase <= 0.5 {
                        lit / 2.
                    } else {
                        1. - lit / 2.
                    };
                    // A thin rim keeps the horizon color legible even at new moon.
                    let radius = icon_rect.width.min(icon_rect.height) / 2.;
                    render_utils::fill_circle(canvas, icon_rect.center(), radius, color);
                    dark_color = [
                        theme.colors.background[0],
                        theme.colors.background[1],
                        theme.colors.background[2],
                        255,
                    ];
                }
                render_utils::draw_moon_phase(canvas, icon_rect, glyph_phase, color, dark_color);
            }
            LunarRenderMode::Emoji => {
                render_utils::draw_text_centered(
                    canvas,
                    moon_emoji(self.cached_phase),
                    icon_rect,
                    &theme.fonts.family,
                    icon_rect.height * 0.9,
                    color,
                );
                // Intrinsic-color emoji cannot be tinted by the text renderer.
                if self.body == Body::Luna {
                    let r = (icon_rect.width.min(icon_rect.height) * 0.09).clamp(1., 2.);
                    render_utils::fill_circle(
                        canvas,
                        hyprdeck_core::Point::new(
                            icon_rect.x + icon_rect.width - r,
                            icon_rect.y + r,
                        ),
                        r,
                        color,
                    );
                }
            }
            LunarRenderMode::Ascii => {
                render_utils::draw_text_centered(
                    canvas,
                    moon_phase_symbol(self.cached_phase),
                    icon_rect,
                    &theme.fonts.family,
                    icon_rect.height,
                    color,
                );
            }
        }
    }

    /// Resolve the configured body string to a `Body`.  Falls back to
    /// `Body::Luna` if the name is unrecognised, logging a warning once.
    fn resolve_body(name: &str) -> Body {
        Body::parse(name).unwrap_or_else(|| {
            tracing::warn!(
                "Lunar module: unrecognised body '{}', falling back to Luna",
                name
            );
            Body::Luna
        })
    }
}

/// Return the Unicode moon-phase emoji for a phase angle in [0.0, 1.0).
///
/// 0.0 = new moon, 0.5 = full moon.
pub fn moon_emoji(phase: f64) -> &'static str {
    let name = phase_name_for_angle(phase);
    name.emoji()
}

/// Return a scalable Unicode geometric symbol representing the moon phase.
///
/// Unlike color emoji, these symbols are drawn by the text font at whatever
/// size cosmic-text is asked for.  0.0 = new moon (dark), 0.5 = full moon (bright).
pub fn moon_phase_symbol(fraction: f64) -> &'static str {
    let phase_idx = ((fraction * 8.0).round() as u8) % 8;
    match phase_idx {
        0 => "●", // new moon — fully dark
        1 => "◗", // waxing crescent
        2 => "◐", // first quarter
        3 => "◒", // waxing gibbous
        4 => "○", // full moon — fully bright
        5 => "◓", // waning gibbous
        6 => "◑", // last quarter
        7 => "◖", // waning crescent
        _ => "●",
    }
}

// Give the first widget in the center cluster some leading room without
// shrinking or re-centering the phase glyph inside its icon slot.
const BAR_LEADING_PAD: f32 = 5.;

impl LunarModule {
    fn bar_leading_pad(&self) -> f32 {
        if self.body == Body::Luna {
            BAR_LEADING_PAD
        } else {
            0.
        }
    }
}

impl PanelModule for LunarModule {
    fn id(&self) -> &str {
        "lunar"
    }

    fn desired_size(&self, theme: &ThemeContext) -> Size {
        let slot = theme.icon_slot_size;
        let mut size = match self.config.display {
            DisplayMode::Verbose => Size::new(slot * 2.0, slot),
            DisplayMode::Icon => {
                if self.config.show_label && !self.cached_name.is_empty() {
                    let text_width =
                        render_utils::estimate_text_width(&self.cached_name, theme.fonts.size);
                    Size::new(slot + text_width + theme.icon_padding.max(2.0), slot)
                } else {
                    Size::new(slot, slot)
                }
            }
        };
        size.width += self.bar_leading_pad();
        size
    }

    fn update(&mut self, ctx: &UpdateContext<'_>) -> bool {
        let before = self.above_horizon;
        let new_phase = if self.body == Body::Luna {
            let minute = ctx.now.timestamp().div_euclid(60);
            if self.last_minute == Some(minute) {
                return false;
            }
            self.last_minute = Some(minute);
            let utc = minute * 60;
            self.above_horizon = self.observer_coords.is_some_and(|(lat, lon)| {
                local_sky::position(local_sky::SkyBody::Moon, utc, lat, lon).alt >= 0.
            });
            local_sky::lunar_phase(utc)
        } else {
            let today = ctx.now.date_naive();
            if self.last_date == Some(today) {
                return false;
            }
            self.last_date = Some(today);
            phase_angle(self.body, today)
        };
        let new_name = phase_name_for_angle(new_phase).label().to_owned();

        let illum_angle = (new_phase - 0.5) * 2.0 * std::f64::consts::PI;
        let illum_frac = (illum_angle.cos() + 1.0) / 2.0;
        let new_illum_pct = (illum_frac * 100.0).round() as u8;

        let changed = before != self.above_horizon
            || (new_phase - self.cached_phase).abs() > 1e-9
            || new_name != self.cached_name;
        self.cached_phase = new_phase;
        self.cached_name = new_name;
        self.cached_illumination_pct = new_illum_pct;
        changed
    }

    fn render(&self, canvas: &mut Pixmap, theme: &ThemeContext, bounds: Rect) {
        let bounds = bounds.inset(0., 0., 0., self.bar_leading_pad());
        match self.config.display {
            DisplayMode::Icon => {
                let icon_slot = if self.config.show_label && !self.cached_name.is_empty() {
                    Rect::new(
                        bounds.x,
                        bounds.y,
                        theme.icon_slot_size.min(bounds.width),
                        bounds.height,
                    )
                } else {
                    bounds
                };
                let icon_bounds = render_utils::icon_content_rect(icon_slot, theme.icon_padding);
                self.draw_phase_icon(canvas, theme, icon_bounds);
                if self.config.show_label && !self.cached_name.is_empty() {
                    let label_x = icon_slot.x + icon_slot.width + theme.icon_padding.max(2.0);
                    let label_rect = Rect::new(
                        label_x,
                        bounds.y,
                        bounds.width - (label_x - bounds.x),
                        bounds.height,
                    );
                    let bold = theme
                        .fonts
                        .bold_family
                        .as_deref()
                        .unwrap_or(&theme.fonts.family);
                    let text_size =
                        render_utils::effective_font_size(bounds.height, theme.fonts.size);
                    render_utils::draw_text(
                        canvas,
                        &self.cached_name,
                        label_rect,
                        bold,
                        text_size,
                        self.bar_color(theme),
                    );
                }
            }
            DisplayMode::Verbose => {
                let readout = format!("{}%", self.cached_illumination_pct);
                render_utils::draw_verbose(
                    canvas,
                    bounds,
                    theme,
                    &readout,
                    self.bar_color(theme),
                    |canvas, icon_rect| {
                        self.draw_phase_icon(canvas, theme, icon_rect);
                    },
                );
            }
        }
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
        let now = chrono::Local::now();
        if self.body == Body::Luna || crate::time_details::drawer_observer().is_some() {
            return Some(Box::new(
                self.terrestrial_popup(local_sky::SkyBody::Moon, now.timestamp()),
            ));
        }
        let phase_fraction = phase_angle(self.body, now.date_naive());
        Some(Box::new(LunarPopup {
            expanded: false,
            observer: None,
            group: None,
            revision: None,
            next_solar: None,
            solar_search_day: None,
            sky_body: local_sky::SkyBody::Moon,
            track: None,
            phase_fraction,
            body_name: self.config.body.clone(),
            illumination_fraction: (1.0 - (std::f64::consts::TAU * phase_fraction).cos()) / 2.0,
            phase_name: phase_name_for_angle(phase_fraction).label().to_owned(),
        }))
    }

    fn supplementary_popup_content(&self, id: &str) -> Option<Box<dyn PopupContent>> {
        (id == "sol").then(|| self.solar_popup_content()).flatten()
    }

    fn config_schema(&self) -> ModuleConfigSchema {
        ModuleConfigSchema {
            module_id: self.id().to_owned(),
            fields: vec![
                ConfigField {
                    key: "display".to_owned(),
                    label: "Display mode".to_owned(),
                    description: "Icon-only square or double-wide icon + illumination percentage."
                        .to_owned(),
                    field_type: ConfigFieldType::LabeledChoice {
                        options: vec!["icon".to_owned(), "verbose".to_owned()],
                        labels: vec!["Icon only".to_owned(), "Icon + value".to_owned()],
                        default: "icon".to_owned(),
                    },
                },
                ConfigField {
                    key: "show_label".to_owned(),
                    label: "Show phase label".to_owned(),
                    description: "Display the moon phase name next to the icon.".to_owned(),
                    field_type: ConfigFieldType::Boolean { default: false },
                },
                ConfigField {
                    key: "body".to_owned(),
                    label: "Celestial body".to_owned(),
                    description:
                        "Which moon to track (luna, phobos, deimos, io, europa, ganymede, titan, triton).".to_owned(),
                    field_type: ConfigFieldType::Text { default: "luna".to_owned() },
                },
                ConfigField {
                    key: "locale".to_owned(),
                    label: "Locale".to_owned(),
                    description:
                        "BCP-47 language tag for phase name localisation (e.g. \"en\", \"zh-TW\").".to_owned(),
                    field_type: ConfigFieldType::Text { default: "en".to_owned() },
                },
                ConfigField {
                    key: "latitude".into(), label:"Observer latitude".into(),
                    description:"Local sky chart latitude in degrees north. Set longitude too.".into(),
                    field_type:ConfigFieldType::Float { default:local_sky::LAT, min:Some(-90.), max:Some(90.) },
                },
                ConfigField {
                    key: "longitude".into(), label:"Observer longitude".into(),
                    description:"Local sky chart longitude in degrees east (west is negative).".into(),
                    field_type:ConfigFieldType::Float { default:local_sky::LON, min:Some(-180.), max:Some(180.) },
                },
                ConfigField {
                    key: "observer_name".into(), label:"Observer label".into(),
                    description:"Local display name for the sky chart. No location requests are made.".into(),
                    field_type:ConfigFieldType::Text { default:String::new() },
                },
                ConfigField {
                    key: "places_path".into(), label:"Offline places database".into(),
                    description:"Optional local places.tsv path; defaults to the HyprDeck user data directory.".into(),
                    field_type:ConfigFieldType::Text { default:String::new() },
                },
                ConfigField {
                    key: "render_mode".to_owned(),
                    label: "Render mode".to_owned(),
                    description: "How the moon icon is drawn: canvas (vector disc, default), emoji (color-emoji font required for color output), ascii (Unicode geometric symbols), icons (reserved; falls back to canvas).".to_owned(),
                    field_type: ConfigFieldType::Choice {
                        options: vec!["canvas".to_owned(), "icons".to_owned(), "emoji".to_owned(), "ascii".to_owned()],
                        default: "canvas".to_owned(),
                    },
                },
            ],
        }
    }
}

// ── Lunar popup ───────────────────────────────────────────────────────────────

/// Popup content for the lunar module — shows canvas-drawn moon, body name, and illumination.
pub struct LunarPopup {
    sky_body: local_sky::SkyBody,
    expanded: bool,
    observer: Option<ObserverPicker>,
    group: Option<std::sync::Arc<crate::time_details::GroupObserver>>,
    revision: Option<u64>,
    next_solar: Option<local_sky::Crossing>,
    solar_search_day: Option<i64>,
    track: Option<local_sky::Track>,
    phase_fraction: f64,
    body_name: String,
    illumination_fraction: f64,
    phase_name: String,
}

impl PopupContent for LunarPopup {
    fn desired_size(&self, _theme: &ThemeContext) -> Size {
        if self.observer.is_some() || self.group.is_some() {
            Size::new(348., if self.expanded { 252. } else { 205. })
        } else {
            Size::new(220., 180.)
        }
    }

    fn render(&self, canvas: &mut Pixmap, theme: &ThemeContext, bounds: Rect) {
        if let Some((observer, _)) = self.group.as_ref().and_then(|g| g.snapshot()) {
            self.render_local_sky(canvas, theme, bounds, &observer, None);
            return;
        }
        if let Some(picker) = &self.observer {
            self.render_local_sky(canvas, theme, bounds, picker.current(), Some(picker));
            return;
        }
        let moon_size = 80.0;
        let moon_bounds = Rect::new(
            bounds.x + (bounds.width - moon_size) / 2.0,
            bounds.y,
            moon_size,
            moon_size,
        );
        let lit_color = theme.colors.foreground;
        let dark_color = render_utils::dim_color(theme.colors.foreground, 0.15);
        render_utils::draw_moon_phase(
            canvas,
            moon_bounds,
            self.phase_fraction,
            lit_color,
            dark_color,
        );

        let bold = theme
            .fonts
            .bold_family
            .as_deref()
            .unwrap_or(&theme.fonts.family);
        let font = &theme.fonts.family;

        // Body name (capitalised)
        let mut body_display = self.body_name.clone();
        if let Some(c) = body_display.get_mut(0..1) {
            c.make_ascii_uppercase();
        }
        let name_rect = Rect::new(bounds.x, bounds.y + 88.0, bounds.width, 24.0);
        render_utils::draw_text_centered(
            canvas,
            &body_display,
            name_rect,
            bold,
            16.0,
            theme.colors.foreground,
        );

        // Phase name (dimmed)
        let dim = render_utils::dim_color(theme.colors.foreground, 0.8);
        let phase_rect = Rect::new(bounds.x, bounds.y + 112.0, bounds.width, 22.0);
        render_utils::draw_text_centered(canvas, &self.phase_name, phase_rect, font, 14.0, dim);

        // Illumination percentage (more dimmed)
        let dim2 = render_utils::dim_color(theme.colors.foreground, 0.6);
        let illum_text = format!("{:.1}% illuminated", self.illumination_fraction * 100.0);
        let illum_rect = Rect::new(bounds.x, bounds.y + 134.0, bounds.width, 22.0);
        render_utils::draw_text_centered(canvas, &illum_text, illum_rect, font, 13.0, dim2);
    }

    fn handle_event(&mut self, event: &InputEvent, bounds: Rect) -> PopupEventResult {
        self.handle_sky_event(event, bounds)
    }

    fn update(&mut self) -> bool {
        if let Some(group) = &self.group {
            let utc = group.utc();
            if let Some((observer, revision)) = group.snapshot() {
                let minute = utc.div_euclid(60);
                if self.revision != Some(revision)
                    || self
                        .track
                        .as_ref()
                        .is_some_and(|track| track.minute != minute)
                    || self.next_solar.is_some_and(|event| event.utc <= utc)
                {
                    self.update_group(&observer, revision, utc);
                    return true;
                }
            }
            return false;
        }
        let utc = chrono::Utc::now().timestamp();
        let (paint, selected) = self
            .observer
            .as_mut()
            .map_or((false, false), ObserverPicker::poll);
        if selected {
            self.recompute_at(utc);
            true
        } else {
            self.refresh_at(utc) | paint
        }
    }
}

#[path = "lunar/sky_view.rs"]
mod sky_view;
pub(crate) use observer::Observer;
pub(crate) use picker::ObserverPicker;
pub(crate) use sky_view::{picker_row, render_picker, render_picker_menu};

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use chrono::TimeZone as _;

    fn date(y: i32, m: u32, d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, d).unwrap()
    }

    #[test]
    fn luna_reference_new_moon() {
        // Jan 6, 2000 is the reference new-moon date for Luna.
        let phase = phase_angle(Body::Luna, date(2000, 1, 6));
        assert!(
            !(0.05..=0.95).contains(&phase),
            "expected near-zero phase at reference new moon, got {phase}"
        );
    }

    #[test]
    fn luna_known_full_moon() {
        // Jan 20, 2000 ≈ full moon.
        let phase = phase_angle(Body::Luna, date(2000, 1, 20));
        assert!(
            (0.47..=0.53).contains(&phase),
            "expected full moon, got {phase}"
        );
    }

    #[test]
    fn moon_emoji_covers_all_8_phases() {
        let phases = [0.0, 0.125, 0.25, 0.375, 0.5, 0.625, 0.75, 0.875];
        for p in phases {
            let e = moon_emoji(p);
            assert!(!e.is_empty(), "emoji should not be empty for phase {p}");
        }
    }

    #[test]
    fn moon_emoji_new_is_dark() {
        assert_eq!(moon_emoji(0.0), "🌑");
    }

    #[test]
    fn moon_emoji_full_is_bright() {
        assert_eq!(moon_emoji(0.5), "🌕");
    }

    #[test]
    fn update_skips_repeated_minute() {
        let mut m = LunarModule::new(LunarConfig::default());
        let state = hyprdeck_core::HyprState::default();
        let t = chrono::Local
            .with_ymd_and_hms(2024, 1, 1, 12, 0, 0)
            .unwrap();
        let ctx = UpdateContext {
            now: t,
            hypr_state: &state,
            output_name: "",
        };
        assert!(m.update(&ctx), "first update should return true");
        assert!(!m.update(&ctx), "same minute should return false");
    }

    fn tick_at(module: &mut LunarModule, utc: i64) -> bool {
        let state = hyprdeck_core::HyprState::default();
        let now = chrono::DateTime::from_timestamp(utc, 0)
            .unwrap()
            .with_timezone(&chrono::Local);
        module.update(&UpdateContext {
            now,
            hypr_state: &state,
            output_name: "",
        })
    }

    #[test]
    fn bar_uses_configured_observer_and_utc_minute_to_recolor_at_crossing() {
        let mut theme = test_theme();
        theme.colors.foreground = [219, 115, 42, 255];
        let before_rise = 1817107200;
        let after_rise = 1817110800;
        for (config, low, high) in [
            ("", [118, 126, 139, 255], sky_view::CYAN),
            (
                "latitude=-43.1566\nlongitude=102.3912",
                sky_view::CYAN,
                [118, 126, 139, 255],
            ),
            (
                "latitude=43.1566",
                [118, 126, 139, 255],
                [118, 126, 139, 255],
            ),
            (
                "body='io'",
                theme.colors.foreground,
                theme.colors.foreground,
            ),
        ] {
            let mut moon = LunarModule::new(toml::from_str(config).unwrap());
            assert!(tick_at(&mut moon, before_rise));
            assert_eq!(moon.bar_color(&theme), low, "{config}");
            assert!(!tick_at(&mut moon, before_rise + 1));
            tick_at(&mut moon, after_rise);
            assert_eq!(moon.bar_color(&theme), high, "{config}");
            if moon.body == Body::Luna {
                assert_eq!(moon.cached_phase, local_sky::lunar_phase(after_rise));
            }
        }
    }

    #[test]
    fn horizon_tint_paints_the_bar_icon_at_1x_and_2x() {
        use hyprdeck_core::PopupState;
        struct IconPreview(LunarModule);
        impl PopupContent for IconPreview {
            fn desired_size(&self, theme: &ThemeContext) -> Size {
                self.0.desired_size(theme)
            }
            fn render(&self, pixmap: &mut Pixmap, theme: &ThemeContext, bounds: Rect) {
                self.0.render(pixmap, theme, bounds);
            }
            fn update(&mut self) -> bool {
                false
            }
            fn handle_event(&mut self, _: &InputEvent, _: Rect) -> PopupEventResult {
                PopupEventResult::Ignored
            }
        }

        let theme = test_theme();
        for mode in ["canvas", "ascii", "emoji"] {
            for (utc, tint) in [
                (1817107200, [118, 126, 139, 255]),
                (1817110800, sky_view::CYAN),
            ] {
                let config = toml::from_str(&format!("render_mode='{mode}'")).unwrap();
                let mut lunar = LunarModule::new(config);
                tick_at(&mut lunar, utc);
                let mut preview = PopupState::new();
                preview.content = Some(Box::new(IconPreview(lunar)));
                for scale in [1, 2] {
                    preview.set_buffer_scale(scale);
                    preview.dirty = true;
                    let mut pm = Pixmap::new(24 * scale as u32, 24 * scale as u32).unwrap();
                    preview.render(&mut pm, &theme, Rect::new(0., 0., 24., 24.));
                    assert!(
                        pm.data().as_chunks::<4>().0.contains(&tint),
                        "{mode} did not paint {tint:?} at {scale}x"
                    );
                }
            }
        }
    }

    #[test]
    fn resolve_unknown_body_falls_back_to_luna() {
        let body = LunarModule::resolve_body("unknown_planet");
        assert_eq!(body, Body::Luna);
    }

    #[test]
    fn moon_phase_symbol_new_is_dark_full_is_bright() {
        assert_eq!(moon_phase_symbol(0.0), "●");
        assert_eq!(moon_phase_symbol(0.5), "○");
    }

    #[test]
    fn moon_phase_symbol_covers_all_8_phases() {
        let phases = [0.0, 0.125, 0.25, 0.375, 0.5, 0.625, 0.75, 0.875];
        for p in phases {
            assert!(!moon_phase_symbol(p).is_empty(), "empty symbol for {p}");
        }
    }

    #[test]
    fn render_mode_deserializes_all_variants() {
        for (toml, expected) in [
            ("render_mode = \"canvas\"", LunarRenderMode::Canvas),
            ("render_mode = \"icons\"", LunarRenderMode::Icons),
            ("render_mode = \"emoji\"", LunarRenderMode::Emoji),
            ("render_mode = \"ascii\"", LunarRenderMode::Ascii),
        ] {
            let config: LunarConfig = toml::from_str(toml).unwrap();
            assert_eq!(config.render_mode, expected, "for input {toml:?}");
        }
    }

    pub(crate) fn test_theme() -> ThemeContext {
        use hyprdeck_core::{ColorPalette, FontConfig, Padding, ResolvedModuleStyles};
        ThemeContext {
            colors: ColorPalette {
                drawer: Default::default(),
                background: [30, 30, 30, 230],
                foreground: [255, 255, 255, 255],
                accent: [80, 160, 255, 255],
                urgent: [255, 80, 80, 255],
                separator: [128, 128, 128, 128],
            },
            fonts: FontConfig {
                family: "sans-serif".into(),
                size: 13.0,
                bold_family: None,
                mono_family: None,
            },
            padding: Padding::default(),
            border_radius: 0.0,
            opacity: 1.0,
            icon_slot_size: 24.0,
            icon_padding: 2.0,
            verbose_text_padding: 4.0,
            module_styles: ResolvedModuleStyles::default(),
        }
    }

    #[test]
    fn luna_reserves_a_leading_gutter_without_shrinking_the_phase() {
        let theme = test_theme();
        let mut lunar = LunarModule::new(LunarConfig::default());
        lunar.cached_phase = 0.5;
        for scale in [1, 2] {
            let desired = lunar.desired_size(&theme);
            assert_eq!(desired.width, theme.icon_slot_size + BAR_LEADING_PAD);
            assert_eq!(desired.height, theme.icon_slot_size);
            let mut actual = Pixmap::new(
                (desired.width as u32) * scale,
                (desired.height as u32) * scale,
            )
            .unwrap();
            let mut expected = Pixmap::new(actual.width(), actual.height()).unwrap();
            let bounds = Rect::new(0., 0., desired.width, desired.height);
            let original_icon_bounds = render_utils::icon_content_rect(
                Rect::new(0., 0., theme.icon_slot_size, desired.height),
                theme.icon_padding,
            );
            let shifted = Rect::new(
                original_icon_bounds.x + BAR_LEADING_PAD,
                original_icon_bounds.y,
                original_icon_bounds.width,
                original_icon_bounds.height,
            );
            hyprdeck_core::popup::with_scale(scale as f32, || {
                lunar.render(&mut actual, &theme, bounds);
                lunar.draw_phase_icon(&mut expected, &theme, shifted);
            });
            assert!(actual.pixels().iter().any(|px| px.alpha() > 0));
            assert_eq!(actual.data(), expected.data());
        }
    }

    #[test]
    fn sky_chart_keeps_offset_bounds_and_draws_both_plots() {
        let t = test_theme();
        let m = LunarModule::new(toml::from_str("").unwrap());
        let p = m.popup_content().unwrap();
        for scale in [1., 1.25, 2.] {
            for w in [300.0, 348.0, 376.0, 392.0] {
                let b = Rect::new(13.25, 17.5, w, p.desired_size(&t).height);
                let mut pm = Pixmap::new((430. * scale) as u32, (245. * scale) as u32).unwrap();
                pm.fill(tiny_skia::Color::from_rgba8(13, 64, 100, 255));
                hyprdeck_core::popup::with_scale(scale, || p.render(&mut pm, &t, b));
                let mut hits = [0; 2];
                for y in 0..pm.height() {
                    for x in 0..pm.width() {
                        let pixel = pm.pixel(x, y).unwrap();
                        if [pixel.red(), pixel.green(), pixel.blue(), pixel.alpha()]
                            == [13, 64, 100, 255]
                        {
                            continue;
                        }
                        let (x, y) = (x as f32 / scale, y as f32 / scale);
                        assert!(x >= b.x && x < b.x + b.width && y >= b.y && y < b.y + b.height);
                        if y > b.y + 98. && y < b.y + 162. {
                            hits[usize::from(x > b.x + 130.)] += 1;
                        }
                    }
                }
                assert!(
                    hits.iter().all(|n| *n > 45),
                    "both charts must paint; hits={hits:?}"
                );
            }
        }
    }

    #[test]
    fn disclosure_grows_in_place_and_paints_only_when_open_at_each_scale() {
        for body in ["lunar", "sol"] {
            assert_disclosure_for(body);
        }
    }

    fn assert_disclosure_for(body: &str) {
        use hyprdeck_core::{MouseButton, PopupState};
        let theme = test_theme();
        let mut popup = PopupState::new();
        // Mimic Time Details: the child uses the shared device scale directly,
        // not the additional standalone popup presentation zoom.
        let lunar = LunarModule::new(LunarConfig::default());
        popup.content = if body == "sol" {
            lunar.supplementary_popup_content("sol")
        } else {
            lunar.popup_content()
        };
        let measure = |p: &PopupState| p.content.as_ref().unwrap().desired_size(&theme).height;
        let input = |x, y, button| InputEvent::MouseRelease { x, y, button };
        for scale in [1, 2] {
            popup.set_buffer_scale(scale);
            for width in [276., 376.] {
                let mut compact = None;
                for (expanded, next) in [
                    (false, Some(input(20., 18., MouseButton::Left))),
                    (true, Some(input(46., 105., MouseButton::Left))),
                    (false, None),
                ] {
                    assert_eq!(measure(&popup), if expanded { 252. } else { 205. });
                    let b = Rect::new(13., 10., width, measure(&popup));
                    let raster_width = 402 * scale as u32;
                    let mut pixmap = Pixmap::new(raster_width, 286 * scale as u32).unwrap();
                    popup.dirty = true;
                    popup.render(&mut pixmap, &theme, b);
                    let painted_below = pixmap
                        .pixels()
                        .chunks_exact(raster_width as usize)
                        .skip(218 * scale as usize)
                        .any(|row| row.iter().any(|px| px.alpha() > 0));
                    assert_eq!(painted_below, expanded);
                    if !expanded {
                        if let Some(expected) = &compact {
                            assert_eq!(
                                pixmap.data(),
                                expected,
                                "closing must restore compact app pixels"
                            );
                        } else {
                            compact = Some(pixmap.data().to_vec());
                        }
                    }
                    for ignored in [
                        input(8., 18., MouseButton::Left),
                        input(20., 18., MouseButton::Right),
                        InputEvent::MousePress {
                            x: 20.,
                            y: 18.,
                            button: MouseButton::Left,
                        },
                    ] {
                        assert!(matches!(
                            popup.handle_event(&ignored, b),
                            Some(PopupEventResult::Ignored)
                        ));
                    }
                    if let Some(next) = next {
                        assert!(matches!(
                            popup.handle_event(&next, b),
                            Some(PopupEventResult::Handled)
                        ));
                    }
                }
            }
        }
    }

    #[test]
    fn non_earth_bodies_and_unconfigured_locations() {
        let theme = test_theme();
        let module: LunarConfig = toml::from_str("body='io'").unwrap();
        assert_eq!(
            LunarModule::new(module)
                .popup_content()
                .unwrap()
                .desired_size(&theme)
                .height,
            180.
        );
        for bad in [
            "latitude=10.5",
            "longitude=20.0",
            "latitude=300.0\nlongitude=2.0",
        ] {
            assert!(
                Observer::from_config(&toml::from_str(bad).unwrap())
                    .track(local_sky::SkyBody::Moon, 0)
                    .is_none()
            );
        }
        let custom = Observer::from_config(&toml::from_str("latitude=0.0\nlongitude=0.0").unwrap())
            .track(local_sky::SkyBody::Moon, 0)
            .unwrap();
        assert_eq!(
            custom.now.alt,
            local_sky::position(local_sky::SkyBody::Moon, 0, 0., 0.).alt
        );
    }

    #[test]
    fn all_render_modes_render_without_panic() {
        let theme = test_theme();
        let state = hyprdeck_core::HyprState::default();
        let t = chrono::Local
            .with_ymd_and_hms(2024, 1, 20, 12, 0, 0)
            .unwrap();
        let ctx = UpdateContext {
            now: t,
            hypr_state: &state,
            output_name: "",
        };

        for mode_toml in ["canvas", "icons", "emoji", "ascii"] {
            for display_toml in ["icon", "verbose"] {
                let config: LunarConfig = toml::from_str(&format!(
                    "render_mode = \"{mode_toml}\"\ndisplay = \"{display_toml}\""
                ))
                .unwrap();
                let mut m = LunarModule::new(config);
                m.update(&ctx);
                let mut pm = Pixmap::new(64, 32).unwrap();
                m.render(&mut pm, &theme, Rect::new(0.0, 0.0, 64.0, 32.0));

                if mode_toml == "canvas" || mode_toml == "icons" {
                    let painted = pm.data().as_chunks::<4>().0.iter().any(|px| px[3] > 0);
                    assert!(painted, "canvas-backed mode {mode_toml} painted nothing");
                }
            }
        }
    }
}

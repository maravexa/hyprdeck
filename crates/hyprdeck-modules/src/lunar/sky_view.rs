use super::{
    local_sky::{self, CrossingKind, SkyBody, Track},
    *,
};
use hyprdeck_core::{Color, MouseButton, Point, popup::raster_transform};
use tiny_skia::{FillRule, Paint, PathBuilder};

pub(super) struct Observer {
    label: String,
    coords: Option<(f64, f64)>,
}

impl Observer {
    pub fn from_config(c: &LunarConfig) -> Self {
        let coords = match (c.latitude, c.longitude) {
            (None, None) => Some((local_sky::LAT, local_sky::LON)),
            (Some(a), Some(b)) if (-90.0..=90.).contains(&a) && (-180.0..=180.).contains(&b) => {
                Some((a, b))
            }
            _ => None,
        };
        let default = if coords == Some((local_sky::LAT, local_sky::LON)) {
            "Rochester, NY"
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
            .take(50)
            .collect();
        Self { coords, label }
    }
    pub fn track(&self, body: SkyBody, utc: i64) -> Option<Track> {
        self.coords.map(|(a, b)| Track::new(body, utc, a, b))
    }
}

fn elevation_point(center: Point, radius: f32, altitude: f64) -> Point {
    let (sin, cos) = altitude.to_radians().sin_cos();
    Point::new(
        center.x + radius * cos as f32,
        center.y - radius * sin as f32,
    )
}

const CYAN: Color = [114, 224, 252, 255];
const BLUE: Color = [47, 90, 135, 255];
const MIDNIGHT: Color = [14, 29, 49, 255];
const WHITE: Color = [242, 248, 255, 255];
const GRAY: Color = [168, 181, 198, 255];
const GRID: Color = [112, 138, 164, 120];

fn elevation_diagram(pm: &mut Pixmap, c: Point, alt: f64, solar: bool, phase: f64) {
    const R: f32 = 29.;
    const GUIDE: f32 = 45.;
    let draw = |pm: &mut Pixmap, a: Point, b: Point, color: Color| {
        render_utils::draw_line(pm, a, b, color, 1.);
    };
    render_utils::fill_circle(pm, c, R + 1., CYAN);
    render_utils::fill_circle(pm, c, R, BLUE);
    let mut bottom = PathBuilder::new();
    let k = (R + 1.) * 0.5522848;
    let r = R + 1.;
    bottom.move_to(c.x + r, c.y);
    bottom.cubic_to(c.x + r, c.y + k, c.x + k, c.y + r, c.x, c.y + r);
    bottom.cubic_to(c.x - k, c.y + r, c.x - r, c.y + k, c.x - r, c.y);
    bottom.close();
    if let Some(path) = bottom.finish() {
        let mut paint = Paint::default();
        paint.set_color_rgba8(MIDNIGHT[0], MIDNIGHT[1], MIDNIGHT[2], 255);
        paint.anti_alias = true;
        pm.fill_path(&path, &paint, FillRule::Winding, raster_transform(), None);
    }
    draw(
        pm,
        Point::new(c.x - R - 8., c.y),
        Point::new(c.x + GUIDE + 12., c.y),
        CYAN,
    );
    let tip = elevation_point(c, GUIDE, alt);
    draw(pm, c, tip, if alt >= 0. { WHITE } else { GRAY });
    sky_marker(pm, tip, solar, phase);
}

fn sky_marker(pm: &mut Pixmap, pt: Point, solar: bool, phase: f64) {
    // Give the symbol a dark backing so its shape survives the plot line.
    render_utils::fill_circle(pm, pt, 8.5, MIDNIGHT);
    if solar {
        render_utils::fill_circle(pm, pt, 3.4, WHITE);
        for i in 0..8 {
            let a = i as f32 * std::f32::consts::TAU / 8.;
            let (sin, cos) = a.sin_cos();
            let from = Point::new(pt.x + 4.9 * cos, pt.y + 4.9 * sin);
            let to = Point::new(pt.x + 7.6 * cos, pt.y + 7.6 * sin);
            render_utils::draw_line(pm, from, to, CYAN, 1.15);
        }
    } else {
        render_utils::fill_circle(pm, pt, 7.25, GRAY);
        // The reusable disc's terminator moves linearly, so drive it by
        // illuminated area rather than the raw orbital angle.
        let lit = (1. - (std::f64::consts::TAU * phase).cos()) / 2.;
        let glyph_phase = if phase <= 0.5 {
            lit / 2.
        } else {
            1. - lit / 2.
        };
        render_utils::draw_moon_phase(
            pm,
            Rect::new(pt.x - 6.4, pt.y - 6.4, 12.8, 12.8),
            glyph_phase,
            WHITE,
            MIDNIGHT,
        );
    }
}

impl LunarPopup {
    pub(super) fn refresh_at(&mut self, utc: i64) -> bool {
        if self
            .track
            .as_ref()
            .is_none_or(|t| t.minute == utc.div_euclid(60))
        {
            return false;
        }
        self.track = self
            .observer
            .as_ref()
            .and_then(|o| o.track(self.sky_body, utc));
        if self.sky_body == SkyBody::Moon {
            self.phase_fraction = local_sky::lunar_phase(utc);
            self.illumination_fraction =
                (1. - (std::f64::consts::TAU * self.phase_fraction).cos()) / 2.;
            self.phase_name = phase_name_for_angle(self.phase_fraction).label().into();
        }
        true
    }

    pub(super) fn handle_sky_event(
        &mut self,
        event: &InputEvent,
        bounds: Rect,
    ) -> PopupEventResult {
        if let InputEvent::MouseRelease {
            x,
            y,
            button: MouseButton::Left,
        } = *event
            && self.track.is_some()
            && bounds.width >= 260.
            && bounds.height >= 200.
            && bounds.contains(Point::new(x, y))
        {
            self.expanded = !self.expanded;
            PopupEventResult::Handled
        } else {
            PopupEventResult::Ignored
        }
    }

    pub(super) fn render_local_sky(
        &self,
        pm: &mut Pixmap,
        t: &ThemeContext,
        b: Rect,
        o: &Observer,
    ) {
        if b.width < 180. || b.height < 42. {
            return;
        }
        let line = |pm: &mut Pixmap, p: Point, q: Point, color: Color, width: f32| {
            render_utils::draw_line(pm, p, q, color, width);
        };
        let text = |pm: &mut Pixmap, s: &str, x: f32, y: f32, w: f32, size: f32, color: Color| {
            if y + 17. <= b.height && w > 4. {
                render_utils::draw_text_ellipsis(
                    pm,
                    s,
                    Rect::new(b.x + x, b.y + y, w, 17.),
                    &t.fonts.family,
                    size,
                    color,
                );
            }
        };
        let solar = self.sky_body == SkyBody::Sun;
        let body_name = if solar { "Sol" } else { "Luna" };
        let heading = format!("{body_name} · {}", o.label);
        let Some(track) = &self.track else {
            text(pm, &heading, 6., 3., b.width - 12., 14., WHITE);
            text(
                pm,
                "Set a valid latitude and longitude.",
                6.,
                26.,
                b.width - 12.,
                13.,
                GRAY,
            );
            return;
        };
        let pos = track.now;
        let status = if pos.alt >= 0. {
            "above horizon"
        } else {
            "below horizon"
        };
        let status = format!("{:+.1}° · {status}", pos.alt);
        let status_width = render_utils::estimate_text_width(&status, 12.) + 7.;
        text(
            pm,
            &heading,
            6.,
            3.,
            b.width - status_width - 18.,
            14.,
            WHITE,
        );
        text(
            pm,
            &status,
            b.width - status_width - 6.,
            3.,
            status_width,
            12.,
            CYAN,
        );
        let date = local_sky::local_clock(track.minute * 60, "%a, %b %-d · UTC%:z");
        text(pm, &date, 6., 22., b.width - 12., 11., GRAY);
        if b.height < 200. || b.width < 260. {
            return;
        }
        let pt = Point::new;
        elevation_diagram(
            pm,
            pt(b.x + 46., b.y + 101.),
            pos.alt,
            solar,
            self.phase_fraction,
        );

        let left = b.x + 123.;
        let right = b.x + b.width - 12.;
        let mid = b.y + 101.;
        let plot = |f: f32, alt: f64| pt(left + (right - left) * f, mid - (alt as f32 / 90.) * 41.);
        let peak = if solar {
            let min = track.daylight_seconds / 60;
            format!(
                "Daylight {}h {:02}m  ·  Solar noon {}",
                min / 60,
                min % 60,
                track.event_clock(track.noon)
            )
        } else {
            format!(
                "{} · {:.0}% lit",
                self.phase_name,
                self.illumination_fraction * 100.
            )
        };
        line(pm, plot(0., 0.), plot(1., 0.), GRID, 1.);
        for (i, pair) in track.points.windows(2).enumerate() {
            let f = i as f32 / (local_sky::STEPS - 1) as f32;
            let next = (i + 1) as f32 / (local_sky::STEPS - 1) as f32;
            line(
                pm,
                plot(f, pair[0].alt),
                plot(next, pair[1].alt),
                if pair[0].alt + pair[1].alt >= 0. {
                    CYAN
                } else {
                    GRAY
                },
                1.55,
            );
        }
        let mark = plot(track.fraction(track.minute * 60), pos.alt);
        line(pm, pt(mark.x, b.y + 57.), pt(mark.x, b.y + 145.), GRID, 1.);
        sky_marker(pm, mark, solar, self.phase_fraction);
        // Use the physical rise/set estimate for markers; its small refraction
        // offset from the geometric baseline is not resolvable at this scale.
        let mut label_right = [f32::NEG_INFINITY; 2];
        let mut hidden = [false; 2];
        for evt in &track.crossings {
            let f = track.fraction(evt.utc);
            let pos = plot(f, 0.);
            let color = if evt.kind == CrossingKind::Rise {
                CYAN
            } else {
                WHITE
            };
            render_utils::fill_circle(pm, pos, 3.5, MIDNIGHT);
            if evt.kind == CrossingKind::Rise {
                line(
                    pm,
                    pt(pos.x - 3., pos.y + 2.),
                    pt(pos.x, pos.y - 3.),
                    color,
                    1.5,
                );
                line(
                    pm,
                    pt(pos.x, pos.y - 3.),
                    pt(pos.x + 3., pos.y + 2.),
                    color,
                    1.5,
                );
            } else {
                line(
                    pm,
                    pt(pos.x - 3., pos.y - 2.),
                    pt(pos.x, pos.y + 3.),
                    color,
                    1.5,
                );
                line(
                    pm,
                    pt(pos.x, pos.y + 3.),
                    pt(pos.x + 3., pos.y - 2.),
                    color,
                    1.5,
                );
            }
            let (row, y, glyph) = match evt.kind {
                CrossingKind::Rise => (0, 76., "↑"),
                CrossingKind::Set => (1, 106., "↓"),
            };
            let label = format!("{glyph} {}", track.event_clock(evt.utc));
            let label_width = 48.;
            let label_x = (pos.x - label_width / 2.).clamp(left, right - label_width);
            if label_x >= label_right[row] + 2. {
                render_utils::fill_rounded_rect(
                    pm,
                    Rect::new(label_x, b.y + y, label_width, 17.),
                    MIDNIGHT,
                    4.,
                );
                text(
                    pm,
                    &label,
                    label_x - b.x + 4.,
                    y,
                    label_width - 5.,
                    10.,
                    color,
                );
                label_right[row] = label_x + label_width;
            } else {
                hidden[row] = true;
            }
        }
        text(pm, "00:00", 123., 145., 32., 10., GRAY);
        text(pm, "24:00", b.width - 43., 145., 38., 10., GRAY);

        let event_label = |kind: CrossingKind, label: &str| {
            let mut times = track
                .crossings
                .iter()
                .filter(|e| e.kind == kind)
                .map(|e| track.event_clock(e.utc))
                .peekable();
            if times.peek().is_none() {
                format!("No {} today", label.to_ascii_lowercase())
            } else {
                format!("{label} {}", times.collect::<Vec<_>>().join(" / "))
            }
        };
        let summary = |row, kind, label| {
            if hidden[row] || !track.crossings.iter().any(|e| e.kind == kind) {
                event_label(kind, label)
            } else {
                String::new()
            }
        };
        let first = summary(0, CrossingKind::Rise, "Rise");
        let second = summary(1, CrossingKind::Set, "Set");
        text(pm, &first, 6., 165., (b.width - 18.) / 2., 11., CYAN);
        text(
            pm,
            &second,
            (b.width - 18.) / 2. + 12.,
            165.,
            (b.width - 18.) / 2.,
            11.,
            WHITE,
        );
        text(pm, &peak, 6., 187., b.width - 12., 12., GRAY);
        if self.expanded {
            line(
                pm,
                pt(b.x + 6., b.y + 204.),
                pt(b.x + b.width - 6., b.y + 204.),
                GRID,
                1.,
            );
            text(
                pm,
                &format!(
                    "{} · {:.1}° azimuth from true north",
                    local_sky::bearing(pos.az),
                    pos.az
                ),
                6.,
                207.,
                b.width - 12.,
                11.,
                WHITE,
            );
            text(
                pm,
                "Altitude is geometric; rise/set use standard refraction.",
                6.,
                222.,
                b.width - 12.,
                11.,
                GRAY,
            );
            text(
                pm,
                "Device time zone. Ignores weather and obstructions.",
                6.,
                235.,
                b.width - 12.,
                11.,
                GRAY,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distinct_markers_show_solar_rays_and_actual_moon_phase() {
        let center = Point::new(12.5, 12.5);
        let render = |sol, phase| {
            let mut p = Pixmap::new(25, 25).unwrap();
            sky_marker(&mut p, center, sol, phase);
            p
        };
        let sun = render(true, 0.5);
        let new = render(false, 0.);
        let full = render(false, 0.5);
        let waxing = render(false, 0.25);
        let waning = render(false, 0.75);
        let brightness = |p: &Pixmap, x, y| p.pixel(x, y).unwrap().red();
        let blue = |p: &Pixmap, x, y| p.pixel(x, y).unwrap().blue();
        assert!(
            blue(&sun, 12, 5) > blue(&new, 12, 5) + 20,
            "radial cyan sun ray"
        );
        assert!(brightness(&full, 12, 12) > brightness(&new, 12, 12) + 150);
        assert!(brightness(&waxing, 15, 12) > brightness(&waxing, 9, 12) + 150);
        assert!(brightness(&waning, 9, 12) > brightness(&waning, 15, 12) + 150);
    }

    #[test]
    fn live_moon_marker_uses_signed_altitude() {
        let pivot = Point::new(52., 122.);
        let points = [-90., -45., -0.1, 0., 0.1, 45., 90.].map(|a| elevation_point(pivot, 46., a));
        assert_eq!(points[3].y, pivot.y);
        assert!(points.windows(2).all(|p| p[0].y > p[1].y));
        let expected = pivot.x + 46. * 0.5f32.sqrt();
        assert!((points[1].x - expected).abs() < 0.001);
        assert!((points[5].x - expected).abs() < 0.001);
    }
}

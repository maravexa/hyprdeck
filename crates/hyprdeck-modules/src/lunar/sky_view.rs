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

fn expand_button(b: Rect) -> Rect {
    Rect::new(b.x + b.width - 100., b.y + 176., 94., 24.)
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
    render_utils::fill_circle(pm, tip, 6.0, if alt >= 0. { CYAN } else { GRAY });
    if solar {
        render_utils::fill_circle(pm, tip, 3.7, WHITE);
    } else {
        render_utils::draw_moon_phase(
            pm,
            Rect::new(tip.x - 5., tip.y - 5., 10., 10.),
            phase,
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
        true
    }

    pub(super) fn handle_sky_event(
        &mut self,
        event: &InputEvent,
        bounds: Rect,
    ) -> PopupEventResult {
        if let InputEvent::MousePress {
            x,
            y,
            button: MouseButton::Left,
        } = *event
            && self.track.is_some()
            && bounds.width >= 260.
            && bounds.height >= 200.
            && expand_button(bounds).contains(Point::new(x, y))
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
        text(pm, &o.label, 6., 0., b.width - 125., 14., WHITE);
        let Some(track) = &self.track else {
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
            "Above horizon"
        } else {
            "Below horizon"
        };
        let right = |pm: &mut Pixmap, s: &str, y: f32, size: f32, color: Color| {
            let w = render_utils::estimate_text_width(s, size) + 4.;
            text(pm, s, b.width - w - 6., y, w, size, color);
        };
        right(pm, status, 0., 13., CYAN);
        right(pm, &format!("{:+.1}° altitude", pos.alt), 17., 13., WHITE);

        let date = local_sky::local_clock(track.minute * 60, "%a, %b %-d · UTC%:z");
        text(pm, &date, 6., 17., b.width - 128., 11., GRAY);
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
        text(pm, &peak, 123., 39., b.width - 135., 11., GRAY);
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
        let mark = plot(track.fraction(track.minute * 60), pos.alt);
        line(pm, pt(mark.x, b.y + 59.), pt(mark.x, b.y + 144.), GRID, 1.);
        render_utils::fill_circle(pm, mark, 3.5, WHITE);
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
        text(pm, &first, 6., 178., (b.width - 112.) / 2., 12., CYAN);
        text(
            pm,
            &second,
            (b.width - 112.) / 2. + 6.,
            178.,
            (b.width - 112.) / 2.,
            12.,
            WHITE,
        );
        let button = expand_button(b);
        render_utils::fill_rounded_rect(pm, button, render_utils::dim_color(CYAN, 0.11), 5.);
        render_utils::stroke_rounded_rect(pm, button, render_utils::dim_color(CYAN, 0.45), 5., 1.);
        render_utils::draw_text_centered(
            pm,
            if self.expanded { "Collapse" } else { "Expand" },
            button,
            &t.fonts.family,
            12.,
            CYAN,
        );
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

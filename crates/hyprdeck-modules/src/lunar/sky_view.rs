use super::{
    local_sky::{self, Position, Track},
    *,
};
use hyprdeck_core::{Color, Point};
use std::f64::consts::TAU;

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
    pub fn track(&self, utc: i64) -> Option<Track> {
        self.coords.map(|(a, b)| Track::new(utc, a, b))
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
        self.track = self.observer.as_ref().and_then(|o| o.track(utc));
        true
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
        let fg = t.colors.foreground;
        let dim = render_utils::dim_color(fg, 0.74);
        let accent = t.colors.accent;
        let line = |pm: &mut Pixmap, p: Point, q: Point, color: Color, width: f32| {
            render_utils::draw_line(pm, p, q, color, width)
        };
        let text = |pm: &mut Pixmap, s: &str, x: f32, y: f32, w: f32, size: f32, color: Color| {
            if y + 18. <= b.height && w > 3. {
                render_utils::draw_text_ellipsis(
                    pm,
                    s,
                    Rect::new(b.x + x, b.y + y, w, 18.),
                    &t.fonts.family,
                    size,
                    color,
                );
            }
        };
        let phase = format!(
            "{} · {:.0}% lit",
            self.phase_name,
            self.illumination_fraction * 100.
        );
        render_utils::draw_moon_phase(
            pm,
            Rect::new(b.x + 6., b.y + 3., 31., 31.),
            self.phase_fraction,
            fg,
            render_utils::dim_color(fg, 0.17),
        );
        text(pm, &o.label, 45., 0., b.width - 50., 15., fg);
        text(pm, &phase, 45., 18., b.width - 50., 12., dim);
        let Some(track) = &self.track else {
            text(
                pm,
                "Set a valid latitude and longitude.",
                6.,
                46.,
                b.width - 12.,
                13.,
                accent,
            );
            return;
        };
        let pos = track.points[local_sky::NOW];
        let status = if pos.alt >= 0. {
            "Above horizon"
        } else {
            "Below horizon"
        };
        text(
            pm,
            &format!("{status}  ·  {:+.1}° altitude", pos.alt),
            6.,
            40.,
            b.width - 12.,
            15.,
            accent,
        );
        text(
            pm,
            &format!(
                "{}   {:.1}° azimuth from true north",
                local_sky::bearing(pos.az),
                pos.az
            ),
            6.,
            60.,
            b.width - 12.,
            13.,
            fg,
        );
        if b.height < 197. || b.width < 260. {
            return;
        }
        // Compass view (north-up): horizon = outer ring, zenith = centre.
        // Only the above-horizon portions belong inside the sky dome.
        let cx = b.x + 65.;
        let cy = b.y + 133.;
        let r = 37.;
        let pt = |x: f32, y: f32| Point::new(x, y);
        for i in 0..72 {
            let circle = |k: i32| {
                let a = TAU * k as f64 / 72.;
                pt(cx + r * a.sin() as f32, cy - r * a.cos() as f32)
            };
            line(pm, circle(i), circle(i + 1), t.colors.separator, 1.);
        }
        let cardinal = |pm: &mut Pixmap, name: &str, dx: f32, dy: f32| {
            render_utils::draw_text_centered(
                pm,
                name,
                Rect::new(cx + dx - 8., cy + dy - 7., 16., 14.),
                &t.fonts.family,
                10.,
                dim,
            );
        };
        cardinal(pm, "N", 0., -r - 9.);
        cardinal(pm, "S", 0., r + 8.);
        cardinal(pm, "E", r + 9., 0.);
        cardinal(pm, "W", -r - 9., 0.);
        render_utils::fill_circle(pm, pt(cx, cy), 1., dim);
        let sky = |p: Position| {
            let d = r * (1. - (p.alt as f32 / 90.).clamp(0., 1.));
            let a = p.az.to_radians();
            pt(cx + d * a.sin() as f32, cy - d * a.cos() as f32)
        };
        for (i, pair) in track.points.windows(2).enumerate() {
            let (p, q) = (pair[0], pair[1]);
            if p.alt >= 0. && q.alt >= 0. {
                line(
                    pm,
                    sky(p),
                    sky(q),
                    if i < local_sky::NOW { dim } else { accent },
                    1.5,
                );
            }
        }
        if pos.alt >= 0. {
            render_utils::fill_circle(pm, sky(pos), 3.6, fg);
        }
        // Same track against time (including negative altitude), with NOW at 1/4.
        let left = b.x + 136.;
        let right = b.x + b.width - 12.;
        let mid = b.y + 131.;
        let graph = |i: usize, p: Position| {
            pt(
                left + (right - left) * i as f32 / (local_sky::STEPS - 1) as f32,
                mid - (p.alt as f32 / 90.) * 35.,
            )
        };
        text(
            pm,
            "Altitude · 24 hours",
            136.,
            82.,
            b.width - 148.,
            11.,
            dim,
        );
        line(pm, pt(left, mid), pt(right, mid), t.colors.separator, 1.);
        for (i, pair) in track.points.windows(2).enumerate() {
            line(
                pm,
                graph(i, pair[0]),
                graph(i + 1, pair[1]),
                if (pair[0].alt + pair[1].alt) > 0. {
                    accent
                } else {
                    dim
                },
                1.7,
            );
        }
        let mark = graph(local_sky::NOW, pos);
        line(
            pm,
            pt(mark.x, mid - 32.),
            pt(mark.x, mid + 32.),
            t.colors.separator,
            1.,
        );
        render_utils::fill_circle(pm, mark, 3.5, fg);
        text(pm, "−6h", 136., 163., 28., 10., dim);
        text(pm, "Now", mark.x - b.x - 9., 163., 30., 10., fg);
        text(pm, "+18h", b.width - 40., 163., 33., 10., dim);
        text(
            pm,
            "Geometric horizon · ignores weather and obstructions",
            6.,
            186.,
            b.width - 12.,
            11.,
            dim,
        );
    }
}

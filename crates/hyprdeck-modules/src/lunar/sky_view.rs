use super::{
    local_sky::{self, Position, Track},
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
    pub fn track(&self, utc: i64) -> Option<Track> {
        self.coords.map(|(a, b)| Track::new(utc, a, b))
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

fn earth_diagram(pm: &mut Pixmap, c: Point, alt: f64, phase: f64, accent: Color, fg: Color) {
    const R: f32 = 29.;
    const GUIDE: f32 = 46.;
    let draw = |pm: &mut Pixmap, a: Point, b: Point, color: Color| {
        render_utils::draw_line(pm, a, b, color, 1.);
    };
    for i in -90_i32..90 {
        if i.rem_euclid(8) > 3 {
            continue;
        }
        draw(
            pm,
            elevation_point(c, GUIDE, i as f64),
            elevation_point(c, GUIDE, (i + 1) as f64),
            render_utils::dim_color(fg, 0.22),
        );
    }
    render_utils::fill_circle(pm, c, R + 1., render_utils::dim_color(accent, 0.56));
    render_utils::fill_circle(pm, c, R, [40, 95, 150, 255]);
    let fill = |pm: &mut Pixmap, builder: PathBuilder, [r, g, b, a]: Color| {
        if let Some(path) = builder.finish() {
            let mut p = Paint::default();
            p.set_color_rgba8(r, g, b, a);
            p.anti_alias = true;
            pm.fill_path(&path, &p, FillRule::Winding, raster_transform(), None);
        }
    };
    // A stylized land silhouette confined to the bright hemisphere.
    let mut land = PathBuilder::new();
    for (i, (x, y)) in [
        (-20., -12.),
        (-16., -19.),
        (-9., -16.),
        (-9., -10.),
        (0., -7.),
        (-1., 2.),
        (-12., 4.),
        (-15., -4.),
        (-22., -6.),
    ]
    .into_iter()
    .enumerate()
    {
        if i == 0 {
            land.move_to(c.x + x, c.y + y);
        } else {
            land.line_to(c.x + x, c.y + y);
        }
    }
    land.close();
    fill(pm, land, [79, 140, 110, 255]);
    let mut land = PathBuilder::new();
    land.move_to(c.x + 5., c.y - 19.);
    land.quad_to(c.x + 17., c.y - 28., c.x + 22., c.y - 12.);
    land.line_to(c.x + 16., c.y - 6.);
    land.line_to(c.x + 9., c.y - 11.);
    land.close();
    fill(pm, land, [79, 140, 110, 255]);

    // Dark half denotes below the observer's horizon, not Earth's night side.
    let mut earth = PathBuilder::new();
    let k = R * 0.5522848;
    earth.move_to(c.x + R, c.y);
    earth.cubic_to(c.x + R, c.y + k, c.x + k, c.y + R, c.x, c.y + R);
    earth.cubic_to(c.x - k, c.y + R, c.x - R, c.y + k, c.x - R, c.y);
    earth.close();
    fill(pm, earth, [13, 28, 51, 255]);

    let horizon = render_utils::dim_color(fg, 0.52);
    let ray = if alt >= 0. {
        accent
    } else {
        render_utils::dim_color(fg, 0.55)
    };
    draw(
        pm,
        Point::new(c.x - R - 5., c.y),
        Point::new(c.x + GUIDE + 11., c.y),
        horizon,
    );
    let outer = elevation_point(c, GUIDE, alt);
    draw(pm, c, outer, ray);
    let steps = (alt.abs() / 5.).ceil() as usize;
    for n in 0..steps {
        draw(
            pm,
            elevation_point(c, 19., alt * n as f64 / steps as f64),
            elevation_point(c, 19., alt * (n + 1) as f64 / steps as f64),
            ray,
        );
    }
    render_utils::fill_circle(pm, c, 2., fg);
    render_utils::fill_circle(pm, outer, 6.3, ray);
    render_utils::draw_moon_phase(
        pm,
        Rect::new(outer.x - 5., outer.y - 5., 10., 10.),
        phase,
        fg,
        [27, 41, 64, 255],
    );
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
        let header_w = if b.width >= 300. {
            b.width - 197.
        } else {
            b.width - 50.
        };
        text(pm, &o.label, 45., 0., header_w, 15., fg);
        text(pm, &phase, 45., 18., header_w, 12., dim);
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
        let altitude = format!("{:+.1}° altitude", pos.alt);
        if b.width >= 300. {
            let right = |pm: &mut Pixmap, s: &str, y: f32, size: f32, color: Color| {
                let width = render_utils::estimate_text_width(s, size) + 4.;
                text(pm, s, b.width - width - 8., y, width, size, color);
            };
            right(pm, status, 0., 14., accent);
            right(pm, &altitude, 18., 13., fg);
        } else {
            text(
                pm,
                &format!("{status} · {altitude}"),
                6.,
                38.,
                b.width - 12.,
                13.,
                accent,
            );
        }
        text(
            pm,
            &format!(
                "{}   {:.1}° azimuth from true north",
                local_sky::bearing(pos.az),
                pos.az
            ),
            6.,
            if b.width >= 300. { 43. } else { 55. },
            b.width - 12.,
            13.,
            fg,
        );
        if b.height < 200. || b.width < 260. {
            return;
        }
        let pt = Point::new;
        earth_diagram(
            pm,
            pt(b.x + 52., b.y + 122.),
            pos.alt,
            self.phase_fraction,
            accent,
            fg,
        );
        text(pm, "Elevation diagram", 6., 174., 124., 11., dim);
        // Same track against time (including negative altitude), with NOW at 1/4.
        let left = b.x + 136.;
        let right = b.x + b.width - 12.;
        let mid = b.y + 122.;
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
            69.,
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
        text(pm, "−6h", 136., 155., 28., 10., dim);
        text(pm, "Now", mark.x - b.x - 9., 155., 30., 10., fg);
        text(pm, "+18h", b.width - 40., 155., 33., 10., dim);
        let button = expand_button(b);
        render_utils::fill_rounded_rect(pm, button, render_utils::dim_color(accent, 0.11), 5.);
        render_utils::stroke_rounded_rect(
            pm,
            button,
            render_utils::dim_color(accent, 0.45),
            5.,
            1.,
        );
        render_utils::draw_text_centered(
            pm,
            if self.expanded { "Collapse" } else { "Expand" },
            button,
            &t.fonts.family,
            12.,
            accent,
        );
        if self.expanded {
            line(
                pm,
                pt(b.x + 6., b.y + 205.),
                pt(b.x + b.width - 6., b.y + 205.),
                t.colors.separator,
                1.,
            );
            text(
                pm,
                "Schematic elevation, not an orbit or day/night line.",
                6.,
                208.,
                b.width - 12.,
                11.,
                dim,
            );
            text(
                pm,
                "Geometric horizon: centre of the Moon at 0°.",
                6.,
                226.,
                b.width - 12.,
                11.,
                dim,
            );
            text(
                pm,
                "Ignores weather, refraction and obstructions.",
                6.,
                244.,
                b.width - 12.,
                11.,
                dim,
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

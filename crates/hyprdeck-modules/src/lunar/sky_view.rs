use super::{
    local_sky::{self, CrossingKind, SkyBody},
    *,
};
use hyprdeck_core::{Color, MouseButton, Point, popup::raster_transform};
use tiny_skia::{FillRule, Paint, PathBuilder};

fn clock_point(center: Point, radius: f32, degrees: f64) -> Point {
    let (sin, cos) = degrees.to_radians().sin_cos();
    Point::new(
        center.x + radius * sin as f32,
        center.y - radius * cos as f32,
    )
}

pub(super) const CYAN: Color = [114, 224, 252, 255];
const BLUE: Color = [47, 90, 135, 255];
const MIDNIGHT: Color = [14, 29, 49, 255];
const WHITE: Color = [242, 248, 255, 255];
const GRAY: Color = [168, 181, 198, 255];
const GRID: Color = [112, 138, 164, 120];

fn triangle(pm: &mut Pixmap, c: Point, width: f32, height: f32, up: bool, color: Color) {
    let dy = if up { height / 2. } else { -height / 2. };
    let mut path = PathBuilder::new();
    path.move_to(c.x, c.y - dy);
    path.line_to(c.x - width / 2., c.y + dy);
    path.line_to(c.x + width / 2., c.y + dy);
    path.close();
    if let Some(path) = path.finish() {
        let mut paint = Paint::default();
        paint.set_color_rgba8(color[0], color[1], color[2], color[3]);
        paint.anti_alias = true;
        pm.fill_path(&path, &paint, FillRule::Winding, raster_transform(), None);
    }
}

fn altitude_status(pm: &mut Pixmap, b: Rect, t: &ThemeContext, alt: f64) {
    let up = alt >= 0.;
    let color = if up { CYAN } else { GRAY };
    let text = format!("{:+.1}°", if alt == 0. { 0. } else { alt });
    let family = &t.fonts.family;
    let width = render_utils::measure_text_line(&text, family, 14.) + 2.;
    let right = b.x + b.width;
    render_utils::draw_text(
        pm,
        &text,
        Rect::new(right - 24. - width, b.y + 2., width, 18.),
        family,
        14.,
        color,
    );
    triangle(pm, Point::new(right - 13., b.y + 11.), 14., 12., up, color);
}

const PICKER_PAD: f32 = 5.;
const PICKER_HEADER: f32 = 31.;
const PICKER_FOOTER: f32 = 21.;

fn picker_button(b: Rect) -> Rect {
    Rect::new(b.x + 49., b.y + 1., b.width - 126., 21.)
}

fn picker_menu(b: Rect) -> Rect {
    Rect::new(
        b.x + 6.,
        b.y + 23.,
        b.width - 12.,
        (b.height - 25.).min(200.),
    )
}

fn picker_input(menu: Rect) -> Rect {
    Rect::new(
        menu.x + PICKER_PAD,
        menu.y + PICKER_PAD,
        menu.width - 2. * PICKER_PAD,
        23.,
    )
}

pub(crate) fn picker_row(menu: Rect, row: usize) -> Rect {
    let row_height = (menu.height - PICKER_HEADER - PICKER_FOOTER) / picker::ROWS as f32;
    Rect::new(
        menu.x + PICKER_PAD,
        menu.y + PICKER_HEADER + row as f32 * row_height,
        menu.width - 2. * PICKER_PAD,
        row_height,
    )
}

fn render_picker_button(pm: &mut Pixmap, t: &ThemeContext, b: Rect, o: &ObserverPicker) {
    render_picker(pm, t, picker_button(b), o);
}

pub(crate) fn render_picker(pm: &mut Pixmap, t: &ThemeContext, r: Rect, o: &ObserverPicker) {
    let role = if o.open {
        render_utils::ControlRole::Selected
    } else {
        render_utils::ControlRole::Secondary
    };
    let ink = render_utils::paint_control(pm, r, t, role, false, o.open);
    if !o.open {
        render_utils::stroke_rounded_rect(pm, r, t.colors.drawer.control_border, 5., 1.);
    }
    render_utils::draw_text_ellipsis(
        pm,
        &o.current().label,
        Rect::new(r.x + 7., r.y, r.width - 14., r.height),
        &t.fonts.family,
        12.,
        ink,
    );
}

pub(crate) fn render_picker_menu(pm: &mut Pixmap, t: &ThemeContext, r: Rect, o: &ObserverPicker) {
    if !o.open {
        return;
    }
    render_utils::fill_rounded_rect(pm, r, t.colors.drawer.separator, 6.);
    render_utils::fill_rounded_rect(
        pm,
        Rect::new(r.x + 1., r.y + 1., r.width - 2., r.height - 2.),
        t.colors.drawer.background,
        5.,
    );
    let input = picker_input(r);
    render_utils::fill_rounded_rect(pm, input, t.colors.drawer.accent, 4.);
    render_utils::fill_rounded_rect(
        pm,
        Rect::new(
            input.x + 1.,
            input.y + 1.,
            input.width - 2.,
            input.height - 2.,
        ),
        t.colors.drawer.surface,
        3.,
    );
    let prompt = if o.query.is_empty() {
        "City, postal code, or lat, lon"
    } else {
        &o.query
    };
    render_utils::draw_text_ellipsis(
        pm,
        prompt,
        Rect::new(input.x + 8., input.y, input.width - 16., input.height),
        &t.fonts.family,
        12.,
        if o.query.is_empty() {
            t.colors.drawer.muted
        } else {
            t.colors.drawer.foreground
        },
    );

    for (i, option) in o.rows.iter().enumerate() {
        let row = picker_row(r, i);
        let selected = i == o.highlight;
        if selected {
            render_utils::fill_rounded_rect(pm, row, t.colors.drawer.selection, 4.);
        }
        render_utils::draw_text_ellipsis(
            pm,
            &o.label(option),
            Rect::new(row.x + 8., row.y, row.width - 16., row.height),
            &t.fonts.family,
            12.,
            if selected {
                t.colors.drawer.accent
            } else {
                t.colors.drawer.foreground
            },
        );
    }
    render_utils::draw_text_ellipsis(
        pm,
        o.hint(),
        Rect::new(
            r.x + 12.,
            r.y + r.height - PICKER_FOOTER,
            r.width - 24.,
            17.,
        ),
        &t.fonts.family,
        10.,
        t.colors.drawer.muted,
    );
}

/// Each span is measured backwards from the clockwise-moving body.
fn orbit_dashes() -> impl Iterator<Item = (f64, f64)> {
    std::iter::successors(Some(42.0_f64), |start| {
        let (length, gap) = trail_spacing(*start);
        let next = start + length + gap;
        (next < 357.).then_some(next)
    })
    .map(|start| (start, trail_spacing(start).0))
}

fn trail_spacing(start: f64) -> (f64, f64) {
    let t = ((start - 42.) / 106.).clamp(0., 1.);
    let ease = t * t * (3. - 2. * t);
    (9. - 8.2 * ease, 2.2 + 11.8 * ease)
}

fn orbit_trail(pm: &mut Pixmap, center: Point, radius: f32, pos: local_sky::Position) {
    let behind = |distance: f64| clock_point(center, radius, pos.clock_degrees - distance);
    let ink = |distance: f64| {
        let a = (pos.clock_degrees - distance).rem_euclid(360.);
        let above = if pos.crosses_horizon {
            !(90. ..270.).contains(&a)
        } else {
            pos.alt >= 0.
        };
        let mut rgba = if above { CYAN } else { GRAY };
        let t = (distance / 176.).clamp(0., 1.);
        rgba[3] = (250. - 146. * t * t * (3. - 2. * t)).round() as u8;
        rgba
    };
    let arc = |pm: &mut Pixmap, start: f64, length: f64| {
        let pieces = (length / 2.).ceil().max(1.) as usize;
        for i in 0..pieces {
            let a = start + length * i as f64 / pieces as f64;
            let b = start + length * (i + 1) as f64 / pieces as f64;
            render_utils::draw_line(pm, behind(a), behind(b), ink((a + b) / 2.), 1.45);
        }
    };
    arc(pm, 0., 39.8);
    for (start, length) in orbit_dashes() {
        if length < 2.0 {
            render_utils::fill_circle(pm, behind(start), 0.85, ink(start));
        } else {
            arc(pm, start, length);
        }
    }
}

fn celestial_diagram(pm: &mut Pixmap, c: Point, pos: local_sky::Position, solar: bool, phase: f64) {
    const R: f32 = 25.;
    const GUIDE: f32 = 40.;
    let draw = |pm: &mut Pixmap, a: Point, b: Point, color: Color| {
        render_utils::draw_line(pm, a, b, color, 1.);
    };
    orbit_trail(pm, c, GUIDE, pos);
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
        Point::new(c.x - GUIDE, c.y),
        Point::new(c.x + GUIDE, c.y),
        CYAN,
    );
    let tip = clock_point(c, GUIDE, pos.clock_degrees);
    draw(pm, c, tip, if pos.alt >= 0. { WHITE } else { GRAY });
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

fn rect_overlaps(a: Rect, b: Rect) -> bool {
    a.x < b.x + b.width && a.x + a.width > b.x && a.y < b.y + b.height && a.y + a.height > b.y
}

fn trace_clear(rect: Rect, curve: &[Point], marker: Point) -> bool {
    !rect_overlaps(rect, Rect::new(marker.x - 11., marker.y - 11., 22., 22.))
        && !curve.windows(2).any(|pair| {
            let [a, b] = [pair[0], pair[1]];
            rect_overlaps(
                rect,
                Rect::new(
                    a.x.min(b.x) - 2.,
                    a.y.min(b.y) - 2.,
                    (a.x - b.x).abs() + 4.,
                    (a.y - b.y).abs() + 4.,
                ),
            )
        })
}

/// This only chooses where to paint text. It never changes the plot coordinates.
fn horizon_label(
    span: Rect,
    curve: &[Point],
    marker: Point,
    anchor: f32,
    width: f32,
    rise: bool,
) -> Option<Rect> {
    let middle = span.center().x;
    let (first, last) = if rise {
        (span.x, middle - 2. - width)
    } else {
        (middle + 2., span.x + span.width - width)
    };
    if last < first {
        return None;
    }
    let desired = if rise {
        anchor - width - 4.
    } else {
        anchor + 4.
    }
    .clamp(first, last);
    // At the horizon first. If a polar/grazing trace spans the whole row
    // locally, try a raised overlay on the same side rather than moving the trace.
    [0., 17., 34., 48.].into_iter().find_map(|lift| {
        let y = span.y - 19. - lift;
        (0..=((last - first).ceil() as usize))
            .map(|dx| (first + dx as f32).min(last))
            .chain([desired])
            .map(|x| Rect::new(x, y, width, 17.))
            .filter(|r| trace_clear(*r, curve, marker))
            .min_by(|a, b| (a.x - desired).abs().total_cmp(&(b.x - desired).abs()))
    })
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
        self.recompute_at(utc);
        true
    }

    pub(super) fn recompute_at(&mut self, utc: i64) {
        if let Some((observer, revision)) = self.group.as_ref().and_then(|group| group.snapshot()) {
            let utc = self.group.as_ref().map_or(utc, |group| group.utc());
            self.update_group(&observer, revision, utc);
            return;
        }
        self.track = self
            .observer
            .as_ref()
            .and_then(|o| o.current().track(self.sky_body, utc));
        self.set_lunar_phase(utc);
    }

    pub(super) fn update_group(&mut self, observer: &Observer, revision: u64, utc: i64) {
        if self.revision != Some(revision) {
            self.next_solar = None;
            self.solar_search_day = None;
        }
        self.revision = Some(revision);
        self.track = observer.track(self.sky_body, utc);
        if self.sky_body == SkyBody::Sun
            && let Some(track) = &self.track
            && (self.next_solar.is_some_and(|event| event.utc <= utc)
                || (self.next_solar.is_none() && self.solar_search_day != Some(track.day.0)))
        {
            self.next_solar = observer.next_solar_event(track, utc);
            self.solar_search_day = Some(track.day.0);
        }
        self.set_lunar_phase(utc);
    }

    fn set_lunar_phase(&mut self, utc: i64) {
        if self.sky_body == SkyBody::Moon {
            self.phase_fraction = local_sky::lunar_phase(utc);
            self.illumination_fraction =
                (1. - (std::f64::consts::TAU * self.phase_fraction).cos()) / 2.;
            self.phase_name = phase_name_for_angle(self.phase_fraction).label().into();
        }
    }

    pub(super) fn handle_sky_event(
        &mut self,
        event: &InputEvent,
        bounds: Rect,
    ) -> PopupEventResult {
        self.handle_sky_event_at(event, bounds, chrono::Utc::now().timestamp())
    }

    pub(super) fn handle_sky_event_at(
        &mut self,
        event: &InputEvent,
        bounds: Rect,
        utc: i64,
    ) -> PopupEventResult {
        if let InputEvent::KeyPress { key, modifiers } = *event {
            return match self
                .observer
                .as_mut()
                .and_then(|picker| picker.key(key, modifiers))
            {
                Some(changed) => {
                    if changed {
                        self.recompute_at(utc);
                    }
                    PopupEventResult::Handled
                }
                None => PopupEventResult::Ignored,
            };
        }
        let InputEvent::MouseRelease {
            x,
            y,
            button: MouseButton::Left,
        } = *event
        else {
            return PopupEventResult::Ignored;
        };
        let at = Point::new(x, y);
        if bounds.width < 260. || bounds.height < 200. || !bounds.contains(at) {
            return PopupEventResult::Ignored;
        }
        if self.group.is_some() {
            self.expanded = !self.expanded;
            return PopupEventResult::Handled;
        }
        let Some(picker) = &mut self.observer else {
            return PopupEventResult::Ignored;
        };
        if self.expanded && picker_button(bounds).contains(at) {
            picker.toggle();
        } else if picker.open {
            let menu = picker_menu(bounds);
            if let Some(row) = (0..picker.rows.len()).find(|&i| picker_row(menu, i).contains(at)) {
                if picker.apply(row) {
                    self.recompute_at(utc);
                }
            } else if !menu.contains(at) {
                picker.close();
            }
        } else {
            self.expanded = !self.expanded;
        }
        PopupEventResult::Handled
    }

    pub(super) fn render_local_sky(
        &self,
        pm: &mut Pixmap,
        t: &ThemeContext,
        b: Rect,
        o: &Observer,
        picker: Option<&ObserverPicker>,
    ) {
        if b.width < 180. || b.height < 42. {
            return;
        }
        // Cosmic Text glyphs can have ink beyond their nominal text advance.
        // A local layer clips that ink, antialiasing and overlays to the card
        // at native pixel density without erasing neighboring drawer content.
        let scale = hyprdeck_core::popup::raster_scale();
        let clip = |edge: f32, limit: u32| (edge * scale).ceil().clamp(0., limit as f32) as u32;
        let x = clip(b.x, pm.width());
        let y = clip(b.y, pm.height());
        let width = clip(b.x + b.width, pm.width()).saturating_sub(x);
        let height = clip(b.y + b.height, pm.height()).saturating_sub(y);
        if width == pm.width() && height == pm.height() {
            self.paint_local_sky(pm, t, b, o, picker);
            return;
        }
        let Some(mut layer) = Pixmap::new(width, height) else {
            return;
        };
        let local = Rect::new(
            b.x - x as f32 / scale,
            b.y - y as f32 / scale,
            b.width,
            b.height,
        );
        self.paint_local_sky(&mut layer, t, local, o, picker);
        pm.draw_pixmap(
            x as i32,
            y as i32,
            layer.as_ref(),
            &tiny_skia::PixmapPaint::default(),
            tiny_skia::Transform::identity(),
            None,
        );
    }

    fn paint_local_sky(
        &self,
        pm: &mut Pixmap,
        t: &ThemeContext,
        b: Rect,
        o: &Observer,
        picker: Option<&ObserverPicker>,
    ) {
        let grouped = picker.is_none();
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
        let name_width = render_utils::measure_text_line(body_name, &t.fonts.family, 14.) + 2.;
        let interactive = self.expanded && b.width >= 260. && b.height >= 200.;
        render_utils::draw_text(
            pm,
            body_name,
            Rect::new(b.x + 6., b.y + 3., name_width, 17.),
            &t.fonts.family,
            14.,
            t.colors.drawer.accent,
        );
        let group_focus = self.group.as_ref().map(|group| group.focus);
        if grouped {
            use crate::time_details::{LunaFocus, SolFocus};
            let f = group_focus.unwrap_or_default();
            let heading = if solar {
                match f.sol {
                    SolFocus::NextEvent => self.next_solar.map_or_else(String::new, |event| {
                        let utc = self.group.as_ref().map_or(0, |group| group.utc());
                        o.solar_event_label(event, utc)
                    }),
                    SolFocus::Daylight => self.track.as_ref().map_or_else(String::new, |t| {
                        let minutes = t.daylight_seconds / 60;
                        format!("Daylight {}h {:02}m", minutes / 60, minutes % 60)
                    }),
                    _ => String::new(),
                }
            } else {
                match f.luna {
                    LunaFocus::Illumination => {
                        format!(
                            "{:.0}% - {}",
                            self.illumination_fraction * 100.,
                            self.phase_name
                        )
                    }
                    LunaFocus::Phase => self.phase_name.clone(),
                    _ => String::new(),
                }
            };
            let left = 6. + name_width + 12.;
            text(
                pm,
                &heading,
                left,
                3.,
                b.width - left - 86.,
                13.,
                t.colors.drawer.foreground,
            );
        } else if let Some(p) = picker.filter(|_| interactive) {
            render_picker_button(pm, t, b, p);
        } else {
            text(
                pm,
                &format!("· {}", o.label),
                6. + name_width + 4.,
                3.,
                b.width - name_width - if self.track.is_some() { 91. } else { 16. },
                14.,
                t.colors.drawer.foreground,
            );
        }
        let Some(track) = &self.track else {
            text(
                pm,
                "Choose a location or set valid coordinates.",
                6.,
                26.,
                b.width - 12.,
                13.,
                t.colors.drawer.muted,
            );
            if let Some(picker) = picker.filter(|_| interactive) {
                render_picker_menu(pm, t, picker_menu(b), picker);
            }
            return;
        };
        let pos = track.now;
        altitude_status(pm, b, t, pos.alt);
        if !grouped {
            let date = o.date_label(track.minute * 60);
            text(
                pm,
                &date,
                6.,
                22.,
                b.width - 12.,
                11.,
                t.colors.drawer.muted,
            );
        }
        if b.height < 200. || b.width < 260. {
            return;
        }
        let pt = Point::new;
        celestial_diagram(
            pm,
            pt(b.x + 53., b.y + 101.),
            pos,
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
                o.event_clock(track, track.noon)
            )
        } else if grouped {
            String::new()
        } else {
            format!(
                "{} · {:.0}% lit",
                self.phase_name,
                self.illumination_fraction * 100.
            )
        };
        line(pm, pt(left, mid), pt(right, mid), GRID, 1.);
        let curve: [_; local_sky::STEPS] = std::array::from_fn(|i| {
            plot(
                i as f32 / (local_sky::STEPS - 1) as f32,
                track.points[i].alt,
            )
        });
        for (i, pair) in track.points.windows(2).enumerate() {
            line(
                pm,
                curve[i],
                curve[i + 1],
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
        let span = Rect::new(left, mid, right - left, 0.);
        let label_limit = span.width / 2. - 2.;
        let font = &t.fonts.family;
        for (kind, word, arrow, color) in [
            (CrossingKind::Rise, "Rise", "↑", CYAN),
            (CrossingKind::Set, "Set", "↓", WHITE),
        ] {
            let rise = kind == CrossingKind::Rise;
            let mut events = track.crossings.iter().filter(|e| e.kind == kind);
            let event = events.next();
            let anchor = event
                .map(|e| plot(track.fraction(e.utc), 0.).x)
                .unwrap_or(if rise { left } else { right });
            let times = |e: &local_sky::Crossing| o.event_clock(track, e.utc);
            let label = event
                .map(|e| format!("{word} {}", times(e)))
                .unwrap_or_else(|| format!("No {}", word.to_ascii_lowercase()));
            let width = |s: &str| render_utils::measure_text_line(s, font, 10.).ceil() + 22.;
            let label = if width(&label) > label_limit || label_limit < 68. {
                event
                    .map(|e| format!("{arrow} {}", times(e)))
                    .unwrap_or(label)
            } else {
                label
            };
            let w = width(&label)
                .max(if label_limit >= 68. { 68. } else { 50. })
                .min(label_limit);
            let slot = horizon_label(span, &curve, mark, anchor, w, rise);
            if let Some(r) = slot {
                render_utils::fill_rounded_rect(pm, r.inset(0., 1., 0., 1.), MIDNIGHT, 4.);
                text(
                    pm,
                    &label,
                    r.x - b.x + 5.,
                    r.y - b.y,
                    r.width - 10.,
                    10.,
                    color,
                );
            }
            let extra: Vec<_> = events.map(times).collect();
            if slot.is_none() || !extra.is_empty() {
                let backup = if slot.is_none() {
                    label
                } else {
                    format!("{word} {}", extra.join(" / "))
                };
                text(
                    pm,
                    &backup,
                    if rise {
                        left - b.x
                    } else {
                        span.center().x - b.x + 2.
                    },
                    165.,
                    label_limit,
                    10.,
                    color,
                );
            }
        }
        sky_marker(pm, mark, solar, self.phase_fraction);
        text(pm, "00:00", left - b.x - 13., 145., 32., 10., GRAY);
        text(pm, "24:00", right - b.x - 24., 145., 32., 10., GRAY);
        text(
            pm,
            &peak,
            6.,
            187.,
            b.width - 12.,
            12.,
            t.colors.drawer.muted,
        );
        if interactive {
            line(
                pm,
                pt(b.x + 6., b.y + 204.),
                pt(b.x + b.width - 6., b.y + 204.),
                render_utils::dim_color(t.colors.drawer.separator, 0.5),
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
                t.colors.drawer.foreground,
            );
            text(
                pm,
                "Altitude is geometric; rise/set use standard refraction.",
                6.,
                222.,
                b.width - 12.,
                11.,
                t.colors.drawer.muted,
            );
            text(
                pm,
                "Ignores weather and obstructions.",
                6.,
                235.,
                b.width - 12.,
                11.,
                t.colors.drawer.muted,
            );
            if let Some(picker) = picker {
                render_picker_menu(pm, t, picker_menu(b), picker);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn preview(config: LunarConfig, body: SkyBody, utc: i64) -> LunarPopup {
        let observer = ObserverPicker::new(&config);
        let track = observer.current().track(body, utc);
        LunarPopup {
            sky_body: body,
            expanded: false,
            observer: Some(observer),
            group: None,
            revision: None,
            next_solar: None,
            solar_search_day: None,
            track,
            phase_fraction: local_sky::lunar_phase(utc),
            body_name: String::new(),
            illumination_fraction: 0.,
            phase_name: String::new(),
        }
    }

    fn release(at: Point) -> InputEvent {
        InputEvent::MouseRelease {
            x: at.x,
            y: at.y,
            button: MouseButton::Left,
        }
    }

    #[test]
    fn picker_changes_both_astronomy_and_clock_without_touching_other_body_or_height() {
        let utc = chrono::DateTime::parse_from_rfc3339("2026-12-08T16:00:00Z")
            .unwrap()
            .timestamp();
        let theme = super::super::tests::test_theme();
        let mut sun = preview(LunarConfig::default(), SkyBody::Sun, utc);
        let moon = preview(LunarConfig::default(), SkyBody::Moon, utc);
        let compact = Rect::new(13., 17., 276., sun.desired_size(&theme).height);
        let expanded = Rect {
            height: 252.,
            ..compact
        };
        assert_eq!(compact.height, 205.);
        let city = "Tokyo";
        let before = sun.track.as_ref().unwrap().now.alt;
        let tap = |p: &mut LunarPopup, at, b| {
            assert!(matches!(
                p.handle_sky_event_at(&release(at), b, utc),
                PopupEventResult::Handled
            ));
        };
        tap(&mut sun, compact.center(), compact);
        assert_eq!(sun.desired_size(&theme).height, expanded.height);
        tap(&mut sun, picker_button(expanded).center(), expanded);
        assert!(sun.observer.as_ref().unwrap().open);
        assert_eq!(sun.desired_size(&theme).height, expanded.height);
        let menu = picker_menu(expanded);
        let picker = sun.observer.as_ref().unwrap();
        let tokyo = picker
            .rows
            .iter()
            .position(|row| picker.label(row) == city)
            .unwrap();
        tap(&mut sun, picker_row(menu, tokyo).center(), expanded);
        let picker = sun.observer.as_ref().unwrap();
        assert!(!picker.open);
        assert_eq!(picker.current().label, city);
        let track = sun.track.as_ref().unwrap();
        assert!((track.now.alt - before).abs() > 30.);
        assert_eq!(
            track.now.alt,
            local_sky::position(SkyBody::Sun, utc, 35.6762, 139.6503).alt
        );
        assert!(
            picker
                .current()
                .date_label(utc)
                .starts_with("Wed, Dec 9 · UTC+09:00")
        );
        assert_eq!(
            moon.observer.as_ref().unwrap().current().label,
            "Rochester, NY"
        );
        assert!(!moon.expanded);
        // Outside the open menu, a click dismisses the list rather than
        // collapsing the card. A normal card click still collapses it.
        tap(&mut sun, picker_button(expanded).center(), expanded);
        let outside = Point::new(expanded.x + 5., expanded.y + 207.);
        tap(&mut sun, outside, expanded);
        assert!(sun.expanded && !sun.observer.as_ref().unwrap().open);
        tap(&mut sun, outside, expanded);
        assert_eq!(sun.desired_size(&theme).height, compact.height);
        tap(&mut sun, compact.center(), compact);
        assert_eq!(sun.observer.as_ref().unwrap().current().label, city);
        tap(&mut sun, picker_button(expanded).center(), expanded);
        tap(&mut sun, picker_row(menu, 0).center(), expanded);
        assert_eq!(sun.track.as_ref().unwrap().now.alt, before);
    }

    #[test]
    fn location_picker_can_recover_from_invalid_configured_coordinates() {
        let utc = 1817110800;
        let config = toml::from_str("latitude=10.5").unwrap();
        let mut popup = preview(config, SkyBody::Moon, utc);
        assert!(popup.track.is_none());
        let b = Rect::new(0., 0., 260., 205.);
        for at in [b.center(), picker_button(b).center()] {
            assert!(matches!(
                popup.handle_sky_event_at(&release(at), b, utc),
                PopupEventResult::Handled
            ));
        }
        let choices = popup.observer.as_ref().unwrap().rows.len();
        let menu = picker_menu(b);
        let row = picker_row(menu, choices - 1);
        assert!(row.y + row.height <= b.height);
        popup.handle_sky_event_at(&release(row.center()), b, utc);
        assert_eq!(
            popup.observer.as_ref().unwrap().current().label,
            "Cape Town"
        );
        assert!(popup.track.is_some());
    }

    #[test]
    fn altitude_triangle_is_large_signed_vector_at_each_buffer_scale() {
        use hyprdeck_core::PopupState;
        let theme = super::super::tests::test_theme();
        let utc = chrono::DateTime::parse_from_rfc3339("2026-12-08T16:00:00Z")
            .unwrap()
            .timestamp();
        let b = Rect::new(13., 17., 276., 205.);
        for (lat, lon, above) in [(43.1566, -77.6088, true), (35.6762, 139.6503, false)] {
            let config = LunarConfig {
                latitude: Some(lat),
                longitude: Some(lon),
                ..Default::default()
            };
            let sun = preview(config, SkyBody::Sun, utc);
            assert_eq!(
                sun.track.as_ref().unwrap().now.alt.is_sign_positive(),
                above
            );
            let mut state = PopupState::new();
            state.content = Some(Box::new(sun));
            for scale in [1, 2] {
                state.set_buffer_scale(scale);
                state.dirty = true;
                let mut pm = Pixmap::new(300 * scale as u32, 230 * scale as u32).unwrap();
                state.render(&mut pm, &theme, b);
                let px = |x: f32, y: f32| {
                    pm.pixel((x * scale as f32) as u32, (y * scale as f32) as u32)
                        .unwrap()
                };
                let c = Point::new(b.x + b.width - 13., b.y + 11.);
                let (wide, narrow) = if above { (4., -4.) } else { (-4., 4.) };
                let tip = px(c.x, c.y + narrow);
                let body = px(c.x + 4., c.y + wide);
                let outside = px(c.x + 4., c.y + narrow);
                let color = if above { CYAN } else { GRAY };
                assert!(tip.alpha() > 128);
                assert_eq!([body.red(), body.green(), body.blue(), body.alpha()], color);
                assert_eq!(outside.alpha(), 0);
                let readout = (c.x as u32 - 58..c.x as u32 - 13).any(|x| {
                    (b.y as u32..b.y as u32 + 20).any(|y| px(x as f32, y as f32).alpha() > 200)
                });
                assert!(readout, "signed degree text painted at {scale}x");
            }
        }
    }

    #[test]
    fn location_menu_uses_logical_coordinates_and_does_not_overflow_at_each_scale() {
        use hyprdeck_core::PopupState;
        let theme = super::super::tests::test_theme();
        let utc = 1817110800;
        let b = Rect::new(13., 17., 260., 252.);
        for scale in [1, 2] {
            let config = LunarConfig {
                latitude: Some(43.4),
                longitude: Some(-77.5),
                ..Default::default()
            };
            let mut popup = preview(config, SkyBody::Moon, utc);
            popup.handle_sky_event_at(&release(b.center()), b, utc);
            let menu = picker_menu(b);
            let row = picker_row(menu, picker::ROWS - 1);
            let mut state = PopupState::new();
            state.content = Some(Box::new(popup));
            state.set_buffer_scale(scale);
            let scale = scale as u32;
            let raster = |p: &mut PopupState| {
                let mut pm = Pixmap::new(300 * scale, 280 * scale).unwrap();
                p.dirty = true;
                p.render(&mut pm, &theme, b);
                pm
            };
            let before = raster(&mut state);
            assert!(matches!(
                state.handle_event(&release(picker_button(b).center()), b),
                Some(PopupEventResult::Handled)
            ));
            let open = raster(&mut state);
            let x = (row.x + 2.) as u32 * scale;
            let y = row.center().y as u32 * scale;
            assert_ne!(before.pixel(x, y), open.pixel(x, y));
            let last = ((b.y + b.height) as u32) * scale;
            assert!(
                open.pixels()
                    .chunks_exact((300 * scale) as usize)
                    .skip(last as usize)
                    .flatten()
                    .all(|p| p.alpha() == 0)
            );
            assert_eq!(
                state.content.as_ref().unwrap().desired_size(&theme).height,
                b.height
            );
            assert!(matches!(
                state.handle_event(&release(row.center()), b),
                Some(PopupEventResult::Handled)
            ));
            let selected = raster(&mut state);
            assert_ne!(open.pixel(x, y), selected.pixel(x, y));
            assert_ne!(before.data(), selected.data());
        }
    }

    #[test]
    fn horizon_overlays_leave_trace_width_and_avoid_the_line_and_marker() {
        for width in [260., 300., 348., 390.] {
            let span = Rect::new(123., 101., width - 135., 0.);
            let trace = |x: f32| Point::new(x, 98. - ((x - span.center().x) * 0.06).abs());
            let curve = [
                trace(span.x),
                trace(span.center().x),
                trace(span.x + span.width),
            ];
            for fraction in [0., 0.25, 0.5, 0.75, 1.] {
                let mark = trace(span.x + span.width * fraction);
                let w = 60_f32.min(span.width / 2. - 2.);
                let rise =
                    horizon_label(span, &curve, mark, span.x + span.width * 0.28, w, true).unwrap();
                let set = horizon_label(span, &curve, mark, span.x + span.width * 0.72, w, false)
                    .unwrap();
                assert!(rise.x + rise.width <= span.center().x && set.x >= span.center().x);
                assert!(
                    [rise, set]
                        .into_iter()
                        .all(|r| trace_clear(r, &curve, mark))
                );
            }
        }
        let span = Rect::new(123., 101., 245., 0.);
        let r = horizon_label(span, &[], Point::new(0., 0.), 190., 60., true).unwrap();
        assert_eq!(r.y + r.height, 99.);
    }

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
    fn comet_trail_transitions_from_long_strokes_to_sparse_dots_behind_the_body() {
        let spans: Vec<_> = orbit_dashes().collect();
        assert_eq!(spans[0], (42., 9.));
        assert!(spans.last().unwrap().0 > 335.);
        assert!(
            spans
                .windows(2)
                .all(|p| p[1].0 > p[0].0 + p[0].1 && p[1].1 <= p[0].1)
        );
        assert!(spans.iter().any(|(_, len)| *len > 2. && *len < 8.));
        assert!(spans.iter().any(|(_, len)| *len < 1.));
        assert!(spans.len() < 37);
        let c = Point::new(42., 42.);
        assert!(clock_point(c, 40., -12.).x < clock_point(c, 40., 0.).x);
    }

    #[test]
    fn clock_marker_walks_clockwise_through_all_four_cardinals() {
        let c = Point::new(50., 100.);
        let actual = [0., 90., 180., 270., 360.].map(|a| clock_point(c, 40., a));
        let expected = [
            (50., 60.),
            (90., 100.),
            (50., 140.),
            (10., 100.),
            (50., 60.),
        ];
        assert!(
            actual
                .into_iter()
                .zip(expected)
                .all(|(a, (x, y))| (a.x - x).abs() < 0.001 && (a.y - y).abs() < 0.001)
        );
    }
}

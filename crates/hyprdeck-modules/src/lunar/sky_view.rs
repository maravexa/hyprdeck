use super::{
    local_sky::{self, CrossingKind, SkyBody},
    *,
};
use hyprdeck_core::{Color, MouseButton, Point, popup::raster_transform};
use tiny_skia::{FillRule, Paint, PathBuilder};

fn elevation_point(center: Point, radius: f32, altitude: f64) -> Point {
    let (sin, cos) = altitude.to_radians().sin_cos();
    Point::new(
        center.x + radius * cos as f32,
        center.y - radius * sin as f32,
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
    render_utils::fill_rounded_rect(pm, r, if o.open { CYAN } else { BLUE }, 5.);
    render_utils::fill_rounded_rect(
        pm,
        Rect::new(r.x + 1., r.y + 1., r.width - 2., r.height - 2.),
        MIDNIGHT,
        4.,
    );
    render_utils::draw_text_ellipsis(
        pm,
        &o.current().label,
        Rect::new(r.x + 7., r.y, r.width - 14., r.height),
        &t.fonts.family,
        12.,
        WHITE,
    );
}

pub(crate) fn render_picker_menu(pm: &mut Pixmap, t: &ThemeContext, r: Rect, o: &ObserverPicker) {
    if !o.open {
        return;
    }
    render_utils::fill_rounded_rect(pm, r, BLUE, 6.);
    render_utils::fill_rounded_rect(
        pm,
        Rect::new(r.x + 1., r.y + 1., r.width - 2., r.height - 2.),
        MIDNIGHT,
        5.,
    );
    let input = picker_input(r);
    render_utils::fill_rounded_rect(pm, input, CYAN, 4.);
    render_utils::fill_rounded_rect(
        pm,
        Rect::new(
            input.x + 1.,
            input.y + 1.,
            input.width - 2.,
            input.height - 2.,
        ),
        [23, 45, 66, 255],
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
        if o.query.is_empty() { GRAY } else { WHITE },
    );

    for (i, option) in o.rows.iter().enumerate() {
        let row = picker_row(r, i);
        let selected = i == o.highlight;
        if selected {
            render_utils::fill_rounded_rect(pm, row, [26, 55, 76, 255], 4.);
        }
        render_utils::draw_text_ellipsis(
            pm,
            &o.label(option),
            Rect::new(row.x + 8., row.y, row.width - 16., row.height),
            &t.fonts.family,
            12.,
            if selected { CYAN } else { WHITE },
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
        GRAY,
    );
}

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

const LABEL_WIDTH: f32 = 48.;
const LABEL_HEIGHT: f32 = 17.;
const SYMBOL_CLEARANCE: f32 = 11.;

fn rects_touch(a: Rect, b: Rect, gap: f32) -> bool {
    a.x < b.x + b.width + gap
        && a.x + a.width + gap > b.x
        && a.y < b.y + b.height + gap
        && a.y + a.height + gap > b.y
}

/// Keep the time by its crossing if possible. Try the next vertical row
/// before sliding it sideways, preserving its association with the arrow.
fn crossing_label_rect(
    anchor_x: f32,
    rise: bool,
    span: Rect,
    live: Point,
    occupied: &[Rect],
) -> Option<Rect> {
    if span.width < LABEL_WIDTH {
        return None;
    }
    let max_x = span.x + span.width - LABEL_WIDTH;
    let x = (anchor_x - LABEL_WIDTH / 2.).clamp(span.x, max_x);
    let marker = Rect::new(
        live.x - SYMBOL_CLEARANCE,
        live.y - SYMBOL_CLEARANCE,
        SYMBOL_CLEARANCE * 2.,
        SYMBOL_CLEARANCE * 2.,
    );
    // Positions are relative to the row just above the plotted area.
    let rows = if rise {
        [21., 0., 51., 71.]
    } else {
        [51., 71., 21., 0.]
    };
    [0., -18., 18., -36., 36.].into_iter().find_map(|offset| {
        rows.into_iter()
            .filter(|dy| dy + LABEL_HEIGHT <= span.height)
            .map(|dy| {
                Rect::new(
                    (x + offset).clamp(span.x, max_x),
                    span.y + dy,
                    LABEL_WIDTH,
                    LABEL_HEIGHT,
                )
            })
            .find(|r| {
                !rects_touch(*r, marker, 0.)
                    && !occupied.iter().any(|other| rects_touch(*r, *other, 2.))
            })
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
            CYAN,
        );
        if grouped {
            let heading = if solar {
                self.next_solar.map_or_else(String::new, |event| {
                    let utc = self.group.as_ref().map_or(0, |group| group.utc());
                    o.solar_event_label(event, utc)
                })
            } else {
                format!("{:.0}% Lit", self.illumination_fraction * 100.)
            };
            text(
                pm,
                &heading,
                6. + name_width + 8.,
                3.,
                b.width - name_width - 93.,
                13.,
                WHITE,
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
                WHITE,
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
                GRAY,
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
            text(pm, &date, 6., 22., b.width - 12., 11., GRAY);
        }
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
                o.event_clock(track, track.noon)
            )
        } else if grouped {
            self.phase_name.clone()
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
        // Use the physical rise/set estimate for markers; its small refraction
        // offset from the geometric baseline is not resolvable at this scale.
        let label_span = Rect::new(left, b.y + 55., right - left, 89.);
        let mut labels = Vec::with_capacity(track.crossings.len());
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
            let (row, glyph) = match evt.kind {
                CrossingKind::Rise => (0, "↑"),
                CrossingKind::Set => (1, "↓"),
            };
            if let Some(rect) = crossing_label_rect(pos.x, row == 0, label_span, mark, &labels) {
                let label = format!("{glyph} {}", o.event_clock(track, evt.utc));
                render_utils::fill_rounded_rect(pm, rect, MIDNIGHT, 4.);
                text(
                    pm,
                    &label,
                    rect.x - b.x + 4.,
                    rect.y - b.y,
                    rect.width - 5.,
                    10.,
                    color,
                );
                labels.push(rect);
            } else {
                hidden[row] = true;
            }
        }
        // A live symbol wins over a nearby horizon arrow as well as the time labels.
        sky_marker(pm, mark, solar, self.phase_fraction);
        text(pm, "00:00", 123., 145., 32., 10., GRAY);
        text(pm, "24:00", b.width - 43., 145., 38., 10., GRAY);

        let event_label = |kind: CrossingKind, label: &str| {
            let mut times = track
                .crossings
                .iter()
                .filter(|e| e.kind == kind)
                .map(|e| o.event_clock(track, e.utc))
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
        if interactive {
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
                "Ignores weather and obstructions.",
                6.,
                235.,
                b.width - 12.,
                11.,
                GRAY,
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
    fn crossing_times_move_off_the_current_symbol_at_any_chart_position() {
        for width in [125., 220., 245.] {
            let span = Rect::new(123., 55., width, 89.);
            for rise in [true, false] {
                for anchor in [span.x, span.center().x, span.x + span.width] {
                    let base =
                        crossing_label_rect(anchor, rise, span, Point::new(0., 0.), &[]).unwrap();
                    let moved =
                        crossing_label_rect(anchor, rise, span, base.center(), &[]).unwrap();
                    assert_ne!((base.x, base.y), (moved.x, moved.y));
                    for x in (123..=(123. + width) as u32).step_by(4) {
                        for y in (60..=142).step_by(3) {
                            let live = Point::new(x as f32, y as f32);
                            let clearance = Rect::new(live.x - 11., live.y - 11., 22., 22.);
                            let placed =
                                crossing_label_rect(anchor, rise, span, live, &[]).unwrap();
                            let other =
                                crossing_label_rect(anchor, !rise, span, live, &[placed]).unwrap();
                            for r in [placed, other] {
                                assert!(r.x >= span.x && r.x + r.width <= span.x + span.width);
                                assert!(r.y >= span.y && r.y + r.height <= span.y + span.height);
                                assert!(!rects_touch(r, clearance, 0.));
                            }
                            assert!(!rects_touch(placed, other, 2.));
                        }
                    }
                }
            }
        }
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

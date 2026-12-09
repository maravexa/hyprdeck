//! Read-only network throughput from monotonic deltas of kernel byte counters.
use std::{
    collections::VecDeque,
    fs,
    path::Path,
    time::{Duration, Instant},
};

use hyprdeck_core::{Pixmap, Point, Rect, ThemeContext};

use crate::render_utils as draw;

pub(super) const SAMPLE_INTERVAL: Duration = Duration::from_secs(2);
const WINDOW: Duration = Duration::from_secs(60);
const MAX_SAMPLES: usize = 32;
pub(super) const GRAPH_HEIGHT: f32 = 133.;
const UP_INK: [u8; 4] = [255, 255, 0, 255];

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Rates {
    pub(crate) rx: f64,
    pub(crate) tx: f64,
}

#[derive(Debug, PartialEq, Eq)]
struct Link {
    name: String,
    index: u32,
}

#[derive(Debug)]
struct Counters {
    link: Link,
    rx: u64,
    tx: u64,
}

#[derive(Clone, Copy)]
struct Sample {
    at: Instant,
    rates: Rates,
}

#[derive(Default)]
pub(super) struct Traffic {
    previous: Option<(Instant, Counters)>,
    samples: VecDeque<Sample>,
}

impl Traffic {
    pub(super) fn observe(&mut self, now: Instant, interface: Option<&str>) -> bool {
        self.record(now, interface.and_then(read_counters))
    }

    #[cfg(test)]
    pub(super) fn fixture_sample(
        &mut self,
        at: Instant,
        iface: &str,
        ifindex: u32,
        rx: u64,
        tx: u64,
    ) {
        self.record(
            at,
            Some(Counters {
                link: Link {
                    name: iface.to_owned(),
                    index: ifindex,
                },
                rx,
                tx,
            }),
        );
    }

    fn record(&mut self, now: Instant, reading: Option<Counters>) -> bool {
        let Some(counters) = reading else {
            let changed = self.previous.take().is_some() || !self.samples.is_empty();
            self.samples.clear();
            return changed;
        };
        if self.previous.as_ref().is_some_and(|(at, _)| now <= *at) {
            // A duplicate/non-monotonic timestamp must not replace the prior baseline.
            return false;
        }
        let next_rates = self.previous.as_ref().and_then(|(at, previous)| {
            let elapsed = now.checked_duration_since(*at)?;
            (previous.link == counters.link && elapsed <= WINDOW).then_some(())?;
            Some(Rates {
                rx: counters.rx.checked_sub(previous.rx)? as f64 * 8. / elapsed.as_secs_f64(),
                tx: counters.tx.checked_sub(previous.tx)? as f64 * 8. / elapsed.as_secs_f64(),
            })
        });
        self.previous = Some((now, counters));
        if let Some(rates) = next_rates {
            self.samples.push_back(Sample { at: now, rates });
            while self.samples.len() > MAX_SAMPLES
                || self
                    .samples
                    .front()
                    .is_some_and(|s| now.duration_since(s.at) > WINDOW)
            {
                self.samples.pop_front();
            }
        } else {
            // A changed route/interface, reset, or clock gap is a new baseline, never a spike.
            self.samples.clear();
        }
        true
    }

    pub(super) fn current(&self) -> Option<Rates> {
        self.samples.back().map(|s| s.rates)
    }

    pub(super) fn render(
        &self,
        canvas: &mut Pixmap,
        theme: &ThemeContext,
        bounds: Rect,
        interface: &str,
    ) {
        let accent = theme.colors.drawer.accent;
        let muted = theme.colors.drawer.muted;
        let font = &theme.fonts.family;
        let y = bounds.y;
        let right = bounds.x + bounds.width;
        let text = |canvas: &mut Pixmap, label: &str, x, y, width, ink| {
            draw::draw_text_ellipsis(canvas, label, Rect::new(x, y, width, 16.), font, 11., ink);
        };
        text(
            canvas,
            &format!("{interface} · THROUGHPUT · LAST 60 S"),
            bounds.x + 8.,
            y + 3.,
            bounds.width - 16.,
            accent,
        );
        let Some(last) = self.samples.back() else {
            text(
                canvas,
                "Waiting for interface samples…",
                bounds.x + 8.,
                y + 53.,
                bounds.width - 16.,
                muted,
            );
            return;
        };
        let axis = self.samples.iter().fold(0., |max: f64, sample| {
            max.max(sample.rates.rx).max(sample.rates.tx)
        });
        let axis = nice_ceiling(axis);
        let plot = Rect::new(bounds.x + 65., y + 31., (bounds.width - 75.).max(1.), 62.);
        let grid = draw::dim_color(theme.colors.drawer.separator, 0.42);
        for i in 0..=4 {
            let x = plot.x + plot.width * i as f32 / 4.;
            draw::draw_line(
                canvas,
                Point::new(x, plot.y),
                Point::new(x, plot.y + plot.height),
                grid,
                0.75,
            );
        }
        for i in 0..=2 {
            let ratio = i as f32 / 2.;
            let yy = plot.y + ratio * plot.height;
            draw::draw_line(
                canvas,
                Point::new(plot.x, yy),
                Point::new(plot.x + plot.width, yy),
                grid,
                0.75,
            );
            text(
                canvas,
                &format_bps(axis * f64::from(1. - ratio)),
                bounds.x + 7.,
                yy - 8.,
                56.,
                muted,
            );
        }
        type RateSeries = ([u8; 4], fn(Rates) -> f64);
        let series: [RateSeries; 2] = [(accent, |r| r.rx), (UP_INK, |r| r.tx)];
        for (ink, field) in series {
            let mut prev: Option<Point> = None;
            for sample in &self.samples {
                let age = last.at.duration_since(sample.at).as_secs_f64();
                let x = (1. - age / WINDOW.as_secs_f64()).clamp(0., 1.) as f32;
                let intensity = (field(sample.rates) / axis).clamp(0., 1.) as f32;
                let point = Point::new(
                    plot.x + x * plot.width,
                    plot.y + (1. - intensity) * plot.height,
                );
                if let Some(other) = prev {
                    draw::draw_line(canvas, other, point, ink, 1.6);
                }
                prev = Some(point);
            }
            if let Some(last_point) = prev {
                draw::fill_circle(canvas, last_point, 2.4, ink);
            }
        }
        text(canvas, "−60s", plot.x, y + 97., plot.width / 2., muted);
        text(canvas, "Now", right - 37., y + 97., 35., muted);
        text(
            canvas,
            "▲ Upload",
            plot.x,
            y + 114.,
            plot.width / 2.,
            UP_INK,
        );
        text(
            canvas,
            "▼ Download",
            plot.x + plot.width / 2.,
            y + 114.,
            plot.width / 2.,
            accent,
        );
    }
}

fn read_counters(iface: &str) -> Option<Counters> {
    if iface.is_empty() || iface == "lo" || iface == "." || iface == ".." || iface.contains('/') {
        return None;
    }
    let path = Path::new("/sys/class/net").join(iface);
    let number = |leaf: &str| {
        fs::read_to_string(path.join(leaf))
            .ok()
            .and_then(|s| s.trim().parse::<u64>().ok())
    };
    let index = u32::try_from(number("ifindex")?).ok()?;
    let rx = number("statistics/rx_bytes")?;
    let tx = number("statistics/tx_bytes")?;
    // The interface can be replaced between the separate reads.
    if number("ifindex")? != u64::from(index) {
        return None;
    }
    Some(Counters {
        link: Link {
            name: iface.to_owned(),
            index,
        },
        rx,
        tx,
    })
}

fn nice_ceiling(bps: f64) -> f64 {
    let bps = bps.max(1000.);
    let magnitude = 10_f64.powf(bps.log10().floor());
    let normalized = bps / magnitude;
    [1., 2., 5., 10.]
        .into_iter()
        .find(|value| *value >= normalized)
        .unwrap_or(10.)
        * magnitude
}

fn format_bps(bps: f64) -> String {
    let (value, unit) = if bps >= 1e9 {
        (bps / 1e9, "Gbps")
    } else if bps >= 1e6 {
        (bps / 1e6, "Mbps")
    } else if bps >= 1e3 {
        (bps / 1e3, "Kbps")
    } else {
        (bps, "bps")
    };
    if unit == "bps" || value >= 10. || value.fract() == 0. {
        format!("{value:.0} {unit}")
    } else {
        format!("{value:.1} {unit}")
    }
}

pub(super) fn render_rate_labels(
    canvas: &mut Pixmap,
    theme: &ThemeContext,
    bounds: Rect,
    rates: Option<Rates>,
    show_tx: bool,
    show_rx: bool,
) {
    let values = |value: Option<f64>| value.map_or_else(|| "—".to_owned(), format_bps);
    let (tx, rx) = rates.map_or((None, None), |r| (Some(r.tx), Some(r.rx)));
    let upload = format!("▲ {}", values(tx));
    let download = format!("▼ {}", values(rx));
    let all = [
        (upload.as_str(), UP_INK),
        (download.as_str(), theme.colors.drawer.accent),
    ];
    match (show_tx, show_rx) {
        (true, true) => render_right(canvas, theme, bounds, &all),
        (true, false) => render_right(canvas, theme, bounds, &all[..1]),
        (false, true) => render_right(canvas, theme, bounds, &all[1..]),
        (false, false) => {}
    }
}

/// Pack the measured labels against the right edge, to the left of disclosure.
pub(super) fn render_right(
    canvas: &mut Pixmap,
    theme: &ThemeContext,
    bounds: Rect,
    labels: &[(&str, [u8; 4])],
) {
    if labels.is_empty() || bounds.width < 12. {
        return;
    }
    let font = &theme.fonts.family;
    let gap = if labels.len() > 1 { 10. } else { 0. };
    let measure = |size| {
        labels
            .iter()
            .map(move |(label, _)| draw::measure_text_line(label, font, size).ceil() + 2.)
    };
    let available = (bounds.width - gap * (labels.len() - 1) as f32).max(0.);
    let size = [12., 11., 10.]
        .into_iter()
        .find(|&size| measure(size).sum::<f32>() <= available);
    if let Some(size) = size {
        let width = measure(size).sum::<f32>() + gap * (labels.len() - 1) as f32;
        let mut x = bounds.x + bounds.width - width;
        for ((label, ink), width) in labels.iter().zip(measure(size)) {
            draw::draw_text(
                canvas,
                label,
                Rect::new(x, bounds.y, width, bounds.height),
                font,
                size,
                *ink,
            );
            x += width + gap;
        }
    } else {
        let width = available / labels.len() as f32;
        for (i, (label, ink)) in labels.iter().enumerate() {
            draw::draw_text_ellipsis(
                canvas,
                label,
                Rect::new(
                    bounds.x + (width + gap) * i as f32,
                    bounds.y,
                    width,
                    bounds.height,
                ),
                font,
                10.,
                *ink,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn readings(name: &str, index: u32, rx: u64, tx: u64) -> Option<Counters> {
        Some(Counters {
            link: Link {
                name: name.to_owned(),
                index,
            },
            rx,
            tx,
        })
    }

    #[test]
    fn throughput_uses_actual_elapsed_seconds_and_direction() {
        let mut t = Traffic::default();
        let at = Instant::now();
        t.record(at, readings("eth0", 2, 100, 100));
        assert_eq!(t.current(), None);
        t.record(
            at + Duration::from_millis(3200),
            readings("eth0", 2, 500, 200),
        );
        assert_eq!(
            t.current(),
            Some(Rates {
                rx: 1000.,
                tx: 250.
            })
        );
        assert!(!t.record(
            at + Duration::from_millis(3200),
            readings("eth0", 2, 999, 999)
        ));
        t.record(
            at + Duration::from_millis(6400),
            readings("eth0", 2, 500, 200),
        );
        assert_eq!(t.current(), Some(Rates { rx: 0., tx: 0. }));
    }

    #[test]
    fn no_rate_invented_across_resets_recreated_links_and_missing_counters() {
        let mut t = Traffic::default();
        let at = Instant::now();
        let mut tick = 0;
        let mut sample = |reading| {
            tick += 2;
            t.record(at + Duration::from_secs(tick), reading);
            t.current()
        };
        assert_eq!(sample(readings("eth", 2, 100, 100)), None);
        assert!(sample(readings("eth", 2, 110, 120)).is_some());
        assert_eq!(sample(readings("eth", 2, 1, 121)), None);
        assert_eq!(sample(readings("wlan", 4, 200, 200)), None);
        assert!(sample(readings("wlan", 4, 201, 202)).is_some());
        assert_eq!(sample(readings("wlan", 5, 300, 300)), None);
        assert_eq!(sample(None), None);
        assert_eq!(sample(readings("wlan", 5, 301, 301)), None);
    }

    #[test]
    fn sample_count_and_time_window_are_bounded() {
        let mut t = Traffic::default();
        let start = Instant::now();
        for i in 0..150 {
            t.record(start + Duration::from_secs(i * 2), readings("e", 9, i, i));
        }
        let last = t.samples.back().unwrap().at;
        assert_eq!(t.samples.len(), 31);
        assert_eq!(last.duration_since(t.samples.front().unwrap().at), WINDOW);
        t.record(last + WINDOW + SAMPLE_INTERVAL, readings("e", 9, 999, 999));
        assert!(t.samples.is_empty());
    }

    #[test]
    fn header_packs_both_directions_to_the_right_and_colors_upload_neon() {
        use hyprdeck_core::{
            ColorPalette, FontConfig, Padding, ResolvedModuleStyles, panel::DrawerColors,
        };
        let drawer = DrawerColors {
            accent: [50, 225, 240, 255],
            ..Default::default()
        };
        let theme = ThemeContext {
            colors: ColorPalette {
                foreground: drawer.foreground,
                accent: drawer.accent,
                separator: drawer.separator,
                background: drawer.background,
                urgent: [255, 0, 0, 255],
                drawer,
            },
            fonts: FontConfig {
                family: "sans-serif".into(),
                size: 13.,
                bold_family: None,
                mono_family: None,
            },
            padding: Padding::default(),
            border_radius: 0.,
            opacity: 1.,
            icon_slot_size: 24.,
            icon_padding: 2.,
            verbose_text_padding: 2.,
            module_styles: ResolvedModuleStyles::default(),
        };
        let mut canvas = Pixmap::new(256, 24).unwrap();
        let bounds = Rect::new(10., 0., 230., 24.);
        let rates = Some(Rates {
            rx: 36_000.,
            tx: 7_500_000.,
        });
        render_rate_labels(&mut canvas, &theme, bounds, rates, true, true);
        let classify = |canvas: &Pixmap, yellow: bool| {
            canvas
                .pixels()
                .iter()
                .enumerate()
                .filter_map(|(i, p)| {
                    let (r, g, b) = (p.red(), p.green(), p.blue());
                    let colored = if yellow {
                        r > 150 && g > 165 && b < 80
                    } else {
                        r < 90 && g > 145 && b > 145
                    };
                    colored.then_some(i % 256)
                })
                .collect::<Vec<_>>()
        };
        let tx = classify(&canvas, true);
        let rx = classify(&canvas, false);
        assert!(!tx.is_empty() && !rx.is_empty());
        assert!(tx.iter().max() < rx.iter().min());
        assert!(*tx.iter().min().unwrap() > 60);
        assert!((224..240).contains(rx.iter().max().unwrap()));
        let mut single = Pixmap::new(256, 24).unwrap();
        render_rate_labels(&mut single, &theme, bounds, rates, true, false);
        assert!(classify(&single, false).is_empty());
        assert!((224..240).contains(classify(&single, true).iter().max().unwrap()));
    }

    #[test]
    fn unit_labels_and_axes_adapt_to_rate() {
        assert_eq!(format_bps(0.), "0 bps");
        assert_eq!(format_bps(72.), "72 bps");
        assert_eq!(format_bps(1200.), "1.2 Kbps");
        assert_eq!(format_bps(7_500_000.), "7.5 Mbps");
        assert_eq!(format_bps(2_000_000_000.), "2 Gbps");
        assert_eq!(nice_ceiling(56_000.), 100_000.);
    }
}

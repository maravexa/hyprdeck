//! Read-only AMD GPU telemetry. This is deliberately not a wall-energy meter.
use std::{
    collections::VecDeque,
    fs,
    path::Path,
    sync::{
        Mutex, OnceLock,
        mpsc::{self, Receiver, TryRecvError},
    },
    time::{Duration, Instant},
};

use hyprdeck_core::{InputEvent, Pixmap, Point, Rect, ThemeContext};

use crate::render_utils as draw;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
struct Sample {
    microwatts: u64,
    busy: Option<u8>,
    adapters: usize,
}

const INTERVAL: Duration = Duration::from_secs(3);
const WINDOW: Duration = Duration::from_secs(120);
const MAX_GAP: Duration = Duration::from_millis(6500);
const LIMIT: usize = 41;

#[derive(Clone, Copy, Debug)]
struct Reading {
    at: Instant,
    watts: Option<f32>,
}

#[derive(Clone, Default)]
struct History(VecDeque<Reading>);

impl History {
    fn record(&mut self, at: Instant, value: Option<Sample>) {
        self.0.push_back(Reading {
            at,
            watts: value.map(|sample| sample.microwatts as f32 / 1_000_000.),
        });
        while self.0.len() > LIMIT
            || self
                .0
                .front()
                .is_some_and(|point| at.saturating_duration_since(point.at) > WINDOW)
        {
            self.0.pop_front();
        }
    }

    fn visible(&self, now: Instant) -> impl Iterator<Item = Reading> + '_ {
        self.0
            .iter()
            .copied()
            .filter(move |point| now.saturating_duration_since(point.at) <= WINDOW)
    }
}

fn shared_history() -> &'static Mutex<History> {
    static HISTORY: OnceLock<Mutex<History>> = OnceLock::new();
    HISTORY.get_or_init(Mutex::default)
}

fn adjacent(earlier: Reading, later: Reading) -> bool {
    earlier.watts.is_some()
        && later.watts.is_some()
        && later.at.saturating_duration_since(earlier.at) <= MAX_GAP
}

fn chart_area(bounds: Rect) -> Rect {
    Rect::new(
        bounds.x + 48.,
        bounds.y + 110.,
        (bounds.width - 59.).max(0.),
        76.,
    )
}

fn sample_hwmon(root: &Path) -> Option<Sample> {
    let mut sample = Sample::default();
    for entry in fs::read_dir(root).ok()?.flatten() {
        let path = entry.path();
        if !fs::read_to_string(path.join("name")).is_ok_and(|name| name.trim() == "amdgpu") {
            continue;
        }
        let Some(uw) = read_number(&path.join("power1_average"))
            .or_else(|| read_number(&path.join("power1_input")))
            .filter(|value| *value <= 2_000_000_000)
        else {
            continue;
        };
        sample.microwatts = sample.microwatts.saturating_add(uw);
        sample.adapters += 1;
        sample.busy = if sample.adapters == 1 {
            read_number(&path.join("device/gpu_busy_percent"))
                .filter(|value| *value <= 100)
                .map(|value| value as u8)
        } else {
            None
        };
    }
    (sample.adapters > 0).then_some(sample)
}

fn read_number(path: &Path) -> Option<u64> {
    fs::read_to_string(path).ok()?.trim().parse().ok()
}

fn projection(sample: Sample, rate: Option<f64>) -> String {
    let kwh = sample.microwatts as f64 * 24. / 1_000_000_000.;
    if let Some(rate) = rate {
        format!("{kwh:.2} kWh/day · ${:.2}/day at this draw", kwh * rate)
    } else {
        format!("{kwh:.2} kWh/day at this draw")
    }
}

pub(super) struct PowerUsage {
    rate: Option<f64>,
    sample: Option<Sample>,
    checked: bool,
    pending: Option<Receiver<Option<Sample>>>,
    last_poll: Option<Instant>,
    history: History,
    hover: Option<f32>,
}

impl PowerUsage {
    pub(super) const HEIGHT: f32 = 208.;

    pub(super) fn focus_label(&self, busy: bool) -> String {
        if let Some(sample) = self.sample {
            if busy {
                sample.busy.map_or_else(
                    || "GPU busy unavailable".into(),
                    |pct| format!("{pct}% GPU busy"),
                )
            } else {
                format!("{:.1} W GPU", sample.microwatts as f64 / 1_000_000.)
            }
        } else if self.checked {
            "GPU sensor unavailable".into()
        } else {
            "Reading GPU…".into()
        }
    }

    pub(super) fn new(rate: Option<f64>) -> Self {
        Self {
            rate: rate.filter(|rate| rate.is_finite() && *rate > 0. && *rate <= 100.),
            sample: None,
            pending: None,
            last_poll: None,
            checked: false,
            history: shared_history()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone(),
            hover: None,
        }
    }

    pub(super) fn update(&mut self) -> bool {
        if let Some(rx) = &self.pending {
            let value = match rx.try_recv() {
                Ok(value) => value,
                Err(TryRecvError::Empty) => return false,
                Err(TryRecvError::Disconnected) => None,
            };
            self.pending = None;
            self.checked = true;
            self.sample = value;
            let mut history = shared_history().lock().unwrap_or_else(|e| e.into_inner());
            history.record(Instant::now(), value);
            self.history.clone_from(&history);
            return true;
        }
        if self.last_poll.is_none_or(|last| last.elapsed() >= INTERVAL) {
            self.last_poll = Some(Instant::now());
            let (tx, rx) = mpsc::sync_channel(1);
            if std::thread::Builder::new()
                .name("hyprdeck-gpu-power".into())
                .spawn(move || {
                    let _ = tx.send(sample_hwmon(Path::new("/sys/class/hwmon")));
                })
                .is_ok()
            {
                self.pending = Some(rx);
            } else if !self.checked {
                self.checked = true;
                return true;
            }
        }
        false
    }

    pub(super) fn render(&self, canvas: &mut Pixmap, theme: &ThemeContext, bounds: Rect) {
        let p = &theme.colors.drawer;
        let font = &theme.fonts.family;
        let line = |y| {
            Rect::new(
                bounds.x + 10.,
                bounds.y + y,
                (bounds.width - 20.).max(0.),
                25.,
            )
        };
        draw::draw_text_ellipsis(canvas, "GPU power", line(4.), font, 15., p.accent);
        if let Some(sample) = self.sample {
            let watts = sample.microwatts as f64 / 1_000_000.;
            let measured = match sample {
                Sample {
                    busy: Some(busy), ..
                } => format!("{watts:.1} W  ·  {busy}% GPU busy"),
                Sample { adapters, .. } if adapters > 1 => {
                    format!("{watts:.1} W  ·  {adapters} AMD GPUs")
                }
                _ => format!("{watts:.1} W  ·  AMD GPU only"),
            };
            draw::draw_text_ellipsis(canvas, &measured, line(30.), font, 14., p.foreground);
            draw::draw_text_ellipsis(
                canvas,
                &projection(sample, self.rate),
                line(54.),
                font,
                12.,
                p.muted,
            );
        } else {
            let text = if self.checked {
                "GPU power sensor unavailable"
            } else {
                "Reading GPU sensor…"
            };
            draw::draw_text_ellipsis(canvas, text, line(30.), font, 13., p.muted);
        }
        self.render_chart(canvas, theme, bounds);
    }

    fn render_chart(&self, canvas: &mut Pixmap, theme: &ThemeContext, bounds: Rect) {
        let p = &theme.colors.drawer;
        let font = &theme.fonts.family;
        let plot = chart_area(bounds);
        if plot.width < 45. {
            return;
        }
        let now = Instant::now();
        let readings = self.history.visible(now).collect::<Vec<_>>();
        let maximum = readings
            .iter()
            .filter_map(|value| value.watts)
            .fold(0., f32::max);
        let top = ((maximum / 20.).ceil() * 20.).max(20.);
        let point_x = |at: Instant| {
            plot.x
                + plot.width
                    * (1. - now.saturating_duration_since(at).as_secs_f32() / WINDOW.as_secs_f32())
        };
        let point = |reading: Reading, watts: f32| {
            Point::new(
                point_x(reading.at),
                plot.y + plot.height * (1. - watts / top),
            )
        };
        let title = Rect::new(
            bounds.x + 10.,
            bounds.y + 83.,
            (bounds.width - 20.).max(0.),
            20.,
        );
        let hovered = self.hover.and_then(|fraction| {
            let hover_x = plot.x + fraction * plot.width;
            readings
                .iter()
                .copied()
                .filter(|point| point.watts.is_some())
                .filter_map(|reading| {
                    let distance = (point_x(reading.at) - hover_x).abs();
                    (distance <= plot.width * MAX_GAP.as_secs_f32() / WINDOW.as_secs_f32())
                        .then_some((reading, distance))
                })
                .min_by(|(_, a), (_, b)| a.total_cmp(b))
                .map(|(reading, _)| reading)
        });
        let heading = if let Some(reading) = hovered {
            format!(
                "{:.1} W · {} s ago",
                reading.watts.unwrap_or_default(),
                now.saturating_duration_since(reading.at).as_secs()
            )
        } else {
            "Last 2 min · GPU watts".into()
        };
        draw::draw_text_ellipsis(canvas, &heading, title, font, 12., p.accent);
        draw::fill_rounded_rect(canvas, plot, draw::dim_color(p.surface, 235. / 255.), 4.);
        let has_sample = readings.iter().any(|r| r.watts.is_some());
        for (index, fraction) in [0., 0.5, 1.].into_iter().enumerate() {
            let y = plot.y + fraction * plot.height;
            let x = plot.x + fraction * plot.width;
            let rule = draw::dim_color(p.separator, if index == 2 { 0.8 } else { 0.45 });
            draw::draw_line(
                canvas,
                Point::new(plot.x, y),
                Point::new(plot.x + plot.width, y),
                rule,
                1.,
            );
            draw::draw_line(
                canvas,
                Point::new(x, plot.y),
                Point::new(x, plot.y + plot.height),
                rule,
                1.,
            );
            if has_sample {
                let watts = top * (1. - fraction);
                draw::draw_text_ellipsis(
                    canvas,
                    &format!("{watts:.0} W"),
                    Rect::new(bounds.x + 10., y - 7., 34., 14.),
                    font,
                    10.,
                    p.muted,
                );
            }
        }
        for (caption, x, w) in [
            ("−2 min", plot.x, 53.),
            ("−1 min", plot.center().x - 26., 53.),
            ("Now", plot.x + plot.width - 29., 29.),
        ] {
            if plot.width >= 133. || (caption != "−1 min" && plot.width >= 85.) || caption == "Now"
            {
                draw::draw_text_ellipsis(
                    canvas,
                    caption,
                    Rect::new(x, plot.y + plot.height + 2., w, 17.),
                    font,
                    10.,
                    p.muted,
                );
            }
        }
        let mut latest = None;
        for (index, reading) in readings.iter().copied().enumerate() {
            let Some(watts) = reading.watts else {
                continue;
            };
            let next = point(reading, watts);
            if let Some(last) = index.checked_sub(1).and_then(|i| readings.get(i)).copied()
                && adjacent(last, reading)
                && let Some(watts) = last.watts
            {
                draw::draw_line(canvas, point(last, watts), next, p.accent, 1.65);
            } else {
                // A single real sample must be visible without fabricating a line.
                draw::fill_circle(canvas, next, 1.9, p.accent);
            }
            latest = Some(next);
        }
        if let Some(point) = latest {
            draw::fill_circle(canvas, point, 2.3, p.accent);
        } else {
            draw::draw_text_centered(canvas, "No samples yet", plot, font, 12., p.muted);
        }
        if let Some(reading) = hovered
            && let Some(watts) = reading.watts
        {
            let sample = point(reading, watts);
            draw::draw_line(
                canvas,
                Point::new(sample.x, plot.y),
                Point::new(sample.x, plot.y + plot.height),
                draw::dim_color(p.accent, 0.55),
                1.,
            );
            draw::fill_circle(canvas, sample, 3., p.accent);
        }
    }

    pub(super) fn handle_event(&mut self, event: &InputEvent, bounds: Rect) -> bool {
        let InputEvent::MouseMove { x, y } = *event else {
            return false;
        };
        let plot = chart_area(bounds);
        let hover = (plot.width >= 45. && plot.contains(Point::new(x, y)))
            .then(|| (x - plot.x) / plot.width);
        std::mem::replace(&mut self.hover, hover) != hover
    }

    pub(super) fn pointer_left(&mut self) -> bool {
        self.hover.take().is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_starts_empty_keeps_two_minutes_and_does_not_join_missing_samples() {
        let mut history = History::default();
        let base = Instant::now();
        let at = |second| base + Duration::from_secs(second);
        let sample = Some(Sample {
            microwatts: 34_000_000,
            ..Sample::default()
        });
        assert_eq!(history.visible(base).count(), 0);
        history.record(at(0), sample);
        let first = history.0[0];
        assert_eq!(first.watts, Some(34.));
        history.record(at(3), sample);
        assert!(adjacent(first, history.0[1]));
        history.record(at(6), None);
        history.record(at(9), sample);
        assert!(!adjacent(history.0[2], history.0[3]));
        history.record(at(18), sample);
        assert!(!adjacent(history.0[3], history.0[4]));
        assert_eq!(history.visible(at(121)).count(), 4);
        for seconds in (21..=300).step_by(3) {
            history.record(at(seconds), sample);
        }
        assert_eq!(history.0.len(), LIMIT);
        assert_eq!(history.0.front().unwrap().at, at(180));
        assert_eq!(history.visible(at(421)).count(), 0);
    }

    #[test]
    fn projection_is_gpu_only_and_uses_only_explicit_rate() {
        let reading = Sample {
            microwatts: 34_000_000,
            busy: Some(0),
            adapters: 1,
        };
        assert_eq!(projection(reading, None), "0.82 kWh/day at this draw");
        assert_eq!(
            projection(reading, Some(0.20)),
            "0.82 kWh/day · $0.16/day at this draw"
        );
        assert!(PowerUsage::new(Some(f64::NAN)).rate.is_none());
    }

    #[test]
    fn reads_only_reported_amd_gpu_power_and_busy() -> std::io::Result<()> {
        let root =
            std::env::temp_dir().join(format!("hyprdeck-gpu-usage-fixture-{}", std::process::id()));
        let gpu = root.join("hwmon2");
        let unrelated = root.join("hwmon1");
        fs::create_dir_all(gpu.join("device"))?;
        fs::create_dir_all(&unrelated)?;
        fs::write(gpu.join("name"), "amdgpu\n")?;
        fs::write(unrelated.join("name"), "other\n")?;
        fs::write(unrelated.join("power1_average"), "200000000\n")?;
        fs::write(gpu.join("power1_input"), "35000000\n")?;
        fs::write(gpu.join("power1_average"), "34000000\n")?;
        fs::write(gpu.join("device/gpu_busy_percent"), "21\n")?;
        assert_eq!(
            sample_hwmon(&root),
            Some(Sample {
                microwatts: 34_000_000,
                busy: Some(21),
                adapters: 1
            })
        );
        fs::remove_file(gpu.join("power1_average"))?;
        assert_eq!(sample_hwmon(&root).map(|s| s.microwatts), Some(35_000_000));
        fs::remove_file(gpu.join("power1_input"))?;
        assert_eq!(sample_hwmon(&root), None);
        fs::remove_dir_all(&root)?;
        Ok(())
    }
}

//! Independent, read-only drawer of running services.
use std::{
    cell::Cell,
    cmp::Ordering,
    collections::{HashMap, HashSet},
    time::Duration,
};

use hyprdeck_core::{
    Color, EventResult, InputEvent, ModuleConfigSchema, MouseButton, PanelModule, Pixmap, Point,
    PopupContent, PopupEventResult, Rect, Size, ThemeContext, UpdateContext, module::keymod,
};

use crate::{
    daemons_snapshot::{self as data, Details, Job, MetricStatus, Poll, Snapshot, Sweep, Unit},
    render_utils as draw,
    service_inventory::{ServiceMetrics, ServiceScope},
};

pub const ID: &str = "daemons";
const SCOPES: [ServiceScope; 2] = [ServiceScope::User, ServiceScope::System];
const INSET: f32 = 14.;
const HEADING: f32 = 94.;
const TOP: f32 = 122.;
const ROW: f32 = 34.;
const DETAIL_FIELDS: f32 = 72.;
const PROCESS_ROW: f32 = 22.;
const BUTTONS: [&str; 5] = ["Both", "User", "System", "Refresh", "Reset"];
const HEADINGS: [&str; 4] = ["Service", "Scope", "CPU", "Memory"];

#[derive(Clone, Copy)]
struct Sort {
    column: usize,
    descending: bool,
}

fn compare_metric(a: Option<f64>, b: Option<f64>, descending: bool) -> Ordering {
    match (a, b) {
        (Some(a), Some(b)) if descending => b.total_cmp(&a),
        (Some(a), Some(b)) => a.total_cmp(&b),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    }
}

fn cpu_text(value: Option<f64>, missing: &str) -> String {
    match value {
        Some(value) if value > 0. && value < 0.1 => "<0.1%".into(),
        Some(value) => format!("{value:.1}%"),
        None => missing.into(),
    }
}

fn memory_text(value: Option<u64>, missing: &str) -> String {
    match value {
        Some(0) => "0 B".into(),
        Some(bytes) if bytes < 104_858 => "<0.1 MiB".into(),
        Some(bytes) if bytes >= 1_073_741_824 => {
            format!("{:.1} GiB", bytes as f64 / 1_073_741_824.)
        }
        Some(bytes) if bytes >= 104_857_600 => format!("{:.0} MiB", bytes as f64 / 1_048_576.),
        Some(bytes) => format!("{:.1} MiB", bytes as f64 / 1_048_576.),
        None => missing.into(),
    }
}

pub(crate) struct DaemonsModule;

impl PanelModule for DaemonsModule {
    fn id(&self) -> &str {
        ID
    }

    fn prefers_natural_side_width(&self) -> bool {
        true
    }

    fn desired_size(&self, theme: &ThemeContext) -> Size {
        Size::new(theme.icon_slot_size, theme.icon_slot_size)
    }

    fn update(&mut self, _: &UpdateContext<'_>) -> bool {
        false
    }

    fn render(&self, canvas: &mut Pixmap, theme: &ThemeContext, bounds: Rect) {
        let glyph = draw::top_bar_glyph(bounds, theme);
        for i in 0..2 {
            let rack = Rect::new(
                glyph.x + glyph.width * 0.12,
                glyph.y + glyph.height * (0.13 + 0.42 * i as f32),
                glyph.width * 0.76,
                glyph.height * 0.30,
            );
            draw::stroke_rounded_rect(canvas, rack, theme.colors.foreground, 1.5, 1.25);
            draw::fill_circle(
                canvas,
                Point::new(rack.x + rack.width * 0.22, rack.center().y),
                1.,
                theme.colors.drawer.emphasis,
            );
        }
    }

    fn handle_event(&mut self, _: &InputEvent, _: Rect) -> EventResult {
        EventResult::Ignored
    }

    fn config_schema(&self) -> ModuleConfigSchema {
        ModuleConfigSchema {
            module_id: ID.to_owned(),
            fields: Vec::new(),
        }
    }

    fn has_popup(&self) -> bool {
        true
    }

    fn popup_content(&self) -> Option<Box<dyn PopupContent>> {
        Some(Box::new(DaemonsDrawer::open()))
    }
}

enum Load<T> {
    Pending(Job<T>),
    Ready(T),
    Unavailable,
}

impl<T: Send + 'static> Load<T> {
    fn start(job: Option<Job<T>>) -> Self {
        job.map_or(Self::Unavailable, Self::Pending)
    }

    fn update(&mut self) -> bool {
        let Self::Pending(job) = self else {
            return false;
        };
        let Poll::Done(value) = job.poll() else {
            return false;
        };
        *self = value.map_or(Self::Unavailable, Self::Ready);
        true
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Focus {
    Button(usize),
    Heading(usize),
    List,
}

#[derive(Clone, Copy)]
struct Table {
    rows: usize,
    open: Option<(usize, f32)>,
    height: f32,
}

impl Table {
    fn y(self, index: usize) -> f32 {
        index as f32 * ROW
            + self
                .open
                .filter(|(row, _)| *row < index)
                .map_or(0., |(_, height)| height)
    }

    fn limit(self) -> f32 {
        (self.y(self.rows) - self.height).max(0.)
    }

    fn hit(self, mut y: f32) -> Option<usize> {
        if let Some((row, height)) = self.open {
            let start = (row + 1) as f32 * ROW;
            if y >= start {
                if y < start + height {
                    return None;
                }
                y -= height;
            }
        }
        let row = (y / ROW).floor() as usize;
        (y >= 0. && row < self.rows).then_some(row)
    }

    fn reveal(self, offset: f32, index: usize, details: bool) -> f32 {
        let start = self.y(index);
        let end = if details {
            self.y(index + 1)
        } else {
            start + ROW
        };
        // On a short output the header stays reachable and the rest can be scrolled.
        offset
            .min(start)
            .max((end - self.height).min(start))
            .clamp(0., self.limit())
    }
}

pub(super) struct DaemonsDrawer {
    scopes: [Load<Snapshot>; 2],
    filter: usize,
    focus: Focus,
    cursor: usize,
    offset: f32,
    selected: Option<Unit>,
    details: Load<Details>,
    sort: Option<Sort>,
    metrics: [HashMap<String, MetricStatus>; 2],
    samples: Option<Sweep>,
    sweep_started: bool,
    elapsed: Duration,
    viewport: Cell<f32>,
    hover: Option<usize>,
}

impl DaemonsDrawer {
    pub(super) fn open() -> Self {
        Self {
            scopes: Self::start_scopes(),
            filter: 0,
            focus: Focus::List,
            cursor: 0,
            offset: 0.,
            selected: None,
            details: Load::Unavailable,
            sort: None,
            metrics: Default::default(),
            samples: None,
            viewport: Cell::new(0.),
            sweep_started: false,
            elapsed: Duration::ZERO,
            hover: None,
        }
    }

    fn start_scopes() -> [Load<Snapshot>; 2] {
        SCOPES.map(|scope| Load::start(data::list(scope)))
    }

    fn scope_index(scope: ServiceScope) -> usize {
        usize::from(scope == ServiceScope::System)
    }

    fn set_filter(&mut self, filter: usize) {
        self.filter = filter;
        self.cursor = 0;
        self.offset = 0.;
        self.selected = None;
        self.details = Load::Unavailable;
        self.hover = None;
    }

    fn activate_button(&mut self, button: usize) {
        if button == 3 {
            if self
                .scopes
                .iter()
                .any(|scope| matches!(scope, Load::Pending(_)))
            {
                return;
            }
            self.samples = None;
            self.metrics = Default::default();
            self.scopes = Self::start_scopes();
            self.sweep_started = false;
            self.elapsed = Duration::ZERO;
            self.set_filter(self.filter);
        } else if button == 4 {
            self.sort = None;
            self.set_filter(0);
        } else if button != self.filter {
            self.set_filter(button);
        }
    }

    fn status(&self, unit: &Unit) -> Option<MetricStatus> {
        self.metrics[Self::scope_index(unit.scope)]
            .get(&unit.name)
            .copied()
    }

    fn missing(&self, unit: &Unit) -> &'static str {
        if !self.sweep_started
            || (self.samples.is_some() && matches!(self.status(unit), Some(MetricStatus::Pending)))
        {
            "…"
        } else {
            "—"
        }
    }

    fn unit_metrics(&self, unit: &Unit) -> ServiceMetrics {
        match self.status(unit) {
            Some(MetricStatus::Available(data)) => data,
            _ => ServiceMetrics::default(),
        }
    }

    fn start_sweep(&mut self) -> bool {
        if self.sweep_started
            || self.viewport.get() < 1.
            || self
                .scopes
                .iter()
                .any(|scope| matches!(scope, Load::Pending(_)))
        {
            return false;
        }
        self.sweep_started = true;
        let snapshots = self.scopes.each_ref().map(|scope| match scope {
            Load::Ready(snapshot) => Some(snapshot),
            _ => None,
        });
        let mut rows = Vec::new();
        let mut seen = HashSet::new();
        for unit in self
            .rows()
            .take((self.viewport.get() / ROW).ceil() as usize)
        {
            if let Some(snapshot) = snapshots[Self::scope_index(unit.scope)] {
                seen.insert((unit.scope, unit.name.as_str()));
                rows.push((snapshot, unit));
            }
        }
        'units: for index in 0..data::SWEEP_LIMIT {
            for snapshot in snapshots.into_iter().flatten() {
                if rows.len() == data::SWEEP_LIMIT {
                    break 'units;
                }
                if let Some(unit) = snapshot.units.get(index)
                    && seen.insert((unit.scope, unit.name.as_str()))
                {
                    rows.push((snapshot, unit));
                }
            }
        }
        let targets: Vec<_> = rows
            .iter()
            .map(|(_, unit)| (unit.scope, unit.name.clone()))
            .collect();
        self.samples = data::metrics(rows);
        if self.samples.is_some() {
            for (scope, name) in targets {
                self.metrics[Self::scope_index(scope)].insert(name, MetricStatus::Pending);
            }
        }
        self.samples.is_some()
    }

    fn sort_by(&mut self, column: usize) {
        let descending = self
            .sort
            .filter(|sort| sort.column == column)
            .map_or(column >= 2, |sort| !sort.descending);
        self.sort = Some(Sort { column, descending });
        self.hover = None;
        let rows: Vec<_> = self.rows().collect();
        let table = self.table(&rows, self.viewport.get());
        if let Some((index, _)) = table.open {
            self.cursor = index;
            self.offset = table.reveal(self.offset, index, true);
        } else {
            self.cursor = 0;
            self.offset = 0.;
        }
    }

    fn rows(&self) -> impl Iterator<Item = &Unit> {
        let mut rows: Vec<_> = self.source_rows().collect();
        if let Some(sort) = self.sort {
            rows.sort_by(|a, b| {
                let name_order = a.name.cmp(&b.name).then_with(|| a.scope.cmp(&b.scope));
                let order = match sort.column {
                    0 => {
                        if sort.descending {
                            b.name.cmp(&a.name)
                        } else {
                            a.name.cmp(&b.name)
                        }
                    }
                    1 => {
                        if sort.descending {
                            b.scope.cmp(&a.scope)
                        } else {
                            a.scope.cmp(&b.scope)
                        }
                    }
                    _ => {
                        let value = |unit| {
                            let metrics = self.unit_metrics(unit);
                            if sort.column == 2 {
                                metrics.cpu_percent
                            } else {
                                metrics.memory_bytes.map(|bytes| bytes as f64)
                            }
                        };
                        compare_metric(value(a), value(b), sort.descending)
                    }
                };
                order.then(name_order)
            });
        }
        rows.into_iter()
    }

    fn source_rows(&self) -> impl Iterator<Item = &Unit> {
        self.scopes
            .iter()
            .enumerate()
            .filter(|(i, _)| self.filter == 0 || *i + 1 == self.filter)
            .filter_map(|(_, scope)| match scope {
                Load::Ready(snapshot) => Some(snapshot.units.iter()),
                _ => None,
            })
            .flatten()
    }

    fn select(&mut self, index: usize) {
        let Some(unit) = self.rows().nth(index).cloned() else {
            return;
        };
        self.cursor = index;
        if self
            .selected
            .as_ref()
            .is_some_and(|row| row.name == unit.name && row.scope == unit.scope)
        {
            self.selected = None;
            self.details = Load::Unavailable;
            return;
        }
        let Load::Ready(snapshot) = &self.scopes[Self::scope_index(unit.scope)] else {
            return;
        };
        self.details = Load::start(data::details(snapshot, &unit));
        self.selected = Some(unit);
    }

    fn button(bounds: Rect, i: usize) -> Rect {
        let step = ((bounds.width - 2. * INSET) / BUTTONS.len() as f32).clamp(1., 101.);
        Rect::new(
            bounds.x + INSET + step * i as f32,
            bounds.y + 8.,
            (step - 5.).max(1.),
            32.,
        )
    }

    fn view(bounds: Rect) -> Rect {
        Rect::new(
            bounds.x + INSET,
            bounds.y + TOP,
            (bounds.width - INSET * 2.).max(0.),
            (bounds.height - TOP - INSET).max(0.),
        )
    }

    fn detail_height(&self) -> f32 {
        let rows = match &self.details {
            Load::Ready(details) => details.processes.len() + 1,
            _ => 1,
        };
        DETAIL_FIELDS + rows as f32 * PROCESS_ROW
    }

    fn table(&self, rows: &[&Unit], height: f32) -> Table {
        let open = self.selected.as_ref().and_then(|selected| {
            rows.iter()
                .position(|unit| unit.scope == selected.scope && unit.name == selected.name)
                .map(|index| (index, self.detail_height()))
        });
        Table {
            rows: rows.len(),
            open,
            height,
        }
    }

    fn ensure_cursor(&mut self, bounds: Rect, details: bool) {
        let rows: Vec<_> = self.rows().collect();
        let table = self.table(&rows, Self::view(bounds).height);
        self.cursor = self.cursor.min(rows.len().saturating_sub(1));
        self.offset = table.reveal(self.offset, self.cursor, details);
    }

    fn hit(&self, bounds: Rect, point: Point) -> Option<usize> {
        let view = Self::view(bounds);
        if !view.contains(point) {
            return None;
        }
        let rows: Vec<_> = self.rows().collect();
        let table = self.table(&rows, view.height);
        table.hit(point.y - view.y + self.offset.clamp(0., table.limit()))
    }

    fn move_focus(&mut self, reverse: bool) {
        let list = BUTTONS.len() + HEADINGS.len();
        let index = match self.focus {
            Focus::Button(i) => i,
            Focus::Heading(i) => BUTTONS.len() + i,
            Focus::List => list,
        };
        let next = (index + if reverse { list } else { 1 }) % (list + 1);
        self.focus = match next {
            i if i == list => Focus::List,
            i if i < BUTTONS.len() => Focus::Button(i),
            i => Focus::Heading(i - BUTTONS.len()),
        };
    }

    fn cell(row: Rect, column: usize) -> Rect {
        let cuts = [0., 0.51, 0.67, 0.81, 1.];
        Rect::new(
            row.x + row.width * cuts[column],
            row.y,
            row.width * (cuts[column + 1] - cuts[column]),
            row.height,
        )
    }

    fn paint_details(&self, canvas: &mut Pixmap, theme: &ThemeContext, area: Rect, unit: &Unit) {
        let c = &theme.colors.drawer;
        let card = area.inset(1., 3., 3., 7.);
        draw::fill_rounded_rect(canvas, card, c.surface, 5.);
        draw::fill_rect(
            canvas,
            Rect::new(card.x, card.y + 5., 2., card.height - 10.),
            c.emphasis,
        );
        let value = self.unit_metrics(unit);
        let status = match (&self.details, self.status(unit)) {
            (_, Some(MetricStatus::Ended)) => "Ended",
            (Load::Ready(details), _) if details.oneshot => "Running task",
            _ => "Running service",
        };
        let pid = match &self.details {
            Load::Ready(details) => details
                .main_pid
                .map_or_else(|| "—".into(), |pid| pid.to_string()),
            Load::Pending(_) => "…".into(),
            Load::Unavailable => "—".into(),
        };
        let fields = [
            ("State", status.to_owned()),
            ("Main PID", pid),
            (
                "Service CPU",
                cpu_text(value.cpu_percent, self.missing(unit)),
            ),
            (
                "Service memory",
                memory_text(value.memory_bytes, self.missing(unit)),
            ),
        ];
        let inner = card.inset(2., 10., 0., 9.);
        for (i, (label, value)) in fields.iter().enumerate() {
            let width = inner.width / 2.;
            let x = inner.x + (i % 2) as f32 * width;
            let y = inner.y + (i / 2) as f32 * 30.;
            text(
                canvas,
                theme,
                label,
                Rect::new(x, y, width - 5., 13.),
                10.,
                c.accent,
            );
            text(
                canvas,
                theme,
                value,
                Rect::new(x, y + 12., width - 5., 17.),
                13.,
                c.foreground,
            );
        }
        let grid_y = area.y + DETAIL_FIELDS - 6.;
        let strip = |y| Rect::new(inner.x, y, inner.width, PROCESS_ROW);
        let detail = match &self.details {
            Load::Ready(detail) if !detail.processes.is_empty() => detail,
            other => {
                let label = if matches!(other, Load::Pending(_)) {
                    "Reading processes…"
                } else {
                    "Visible processes unavailable"
                };
                text(canvas, theme, label, strip(grid_y), 11., c.muted);
                return;
            }
        };
        let wide = inner.width >= 280.;
        let (labels, cuts): (&[&str], &[f32]) = if wide {
            (
                &["Process", "PID", "CPU time", "RSS"],
                &[0., 0.42, 0.60, 0.80, 1.],
            )
        } else {
            (&["Process", "PID", "RSS"], &[0., 0.48, 0.73, 1.])
        };
        let cell = |y, i: usize| {
            Rect::new(
                inner.x + inner.width * cuts[i] + 2.,
                y,
                inner.width * (cuts[i + 1] - cuts[i]) - 4.,
                PROCESS_ROW,
            )
        };
        draw::fill_rounded_rect(canvas, strip(grid_y), c.selection, 3.);
        for (i, label) in labels.iter().enumerate() {
            text(canvas, theme, label, cell(grid_y, i), 11., c.accent);
        }
        for (i, process) in detail
            .processes
            .iter()
            .filter(|_| !matches!(self.status(unit), Some(MetricStatus::Ended)))
            .enumerate()
        {
            let y = grid_y + (i + 1) as f32 * PROCESS_ROW;
            if i % 2 == 0 {
                draw::fill_rect(canvas, strip(y), c.background);
            }
            text(canvas, theme, &process.name, cell(y, 0), 11., c.foreground);
            text(
                canvas,
                theme,
                &process.pid.to_string(),
                cell(y, 1),
                11.,
                c.foreground,
            );
            if wide {
                let cpu = process.cpu_seconds.map_or_else(
                    || "—".into(),
                    |sec| {
                        if sec >= 3600 {
                            format!("{}h {}m", sec / 3600, (sec % 3600) / 60)
                        } else if sec >= 60 {
                            format!("{}m {}s", sec / 60, sec % 60)
                        } else {
                            format!("{sec}s")
                        }
                    },
                );
                text(canvas, theme, &cpu, cell(y, 2), 11., c.foreground);
            }
            text(
                canvas,
                theme,
                &memory_text(process.resident_bytes, "—"),
                cell(y, if wide { 3 } else { 2 }),
                11.,
                c.foreground,
            );
        }
    }
}

fn text(
    canvas: &mut Pixmap,
    theme: &ThemeContext,
    label: &str,
    rect: Rect,
    size: f32,
    color: Color,
) {
    let font = &theme.fonts.family;
    let fits = |value: &str| draw::measure_text_line(value, font, size) <= rect.width - 1.;
    if rect.width <= 1. {
        return;
    }
    if fits(label) {
        draw::draw_text(canvas, label, rect, font, size, color);
    } else if fits("…") {
        // Use shaped widths so a long name stays on one line even in a narrow table.
        let ends: Vec<_> = label.char_indices().map(|(end, _)| end).collect();
        let count = ends.partition_point(|&end| fits(&format!("{}…", &label[..end])));
        let end = ends[count.saturating_sub(1)];
        draw::draw_text(
            canvas,
            &format!("{}…", &label[..end]),
            rect,
            font,
            size,
            color,
        );
    }
}

impl PopupContent for DaemonsDrawer {
    fn desired_size(&self, _: &ThemeContext) -> Size {
        Size::new(440., 520.)
    }

    fn presentation_scale(&self) -> f32 {
        1.
    }

    fn render(&self, canvas: &mut Pixmap, theme: &ThemeContext, bounds: Rect) {
        let c = &theme.colors.drawer;
        let view = Self::view(bounds);
        self.viewport.set(view.height);
        draw::fill_rect(canvas, bounds, c.background);
        let full = |y, height| {
            Rect::new(
                bounds.x + INSET,
                bounds.y + y,
                (bounds.width - INSET * 2.).max(1.),
                height,
            )
        };
        for (i, name) in BUTTONS.iter().enumerate() {
            let button = Self::button(bounds, i);
            let active = i == self.filter;
            draw::fill_rounded_rect(
                canvas,
                button,
                if active { c.selection } else { c.surface },
                6.,
            );
            if self.focus == Focus::Button(i) {
                draw::stroke_rounded_rect(canvas, button, c.emphasis, 6., 2.);
            }
            draw::draw_text_centered(canvas, name, button, &theme.fonts.family, 13., c.foreground);
        }
        for (index, scope) in SCOPES.into_iter().enumerate() {
            let label = scope.label();
            let summary = match &self.scopes[index] {
                Load::Pending(_) => format!("{label}  loading…"),
                Load::Unavailable => format!("{label}  unavailable"),
                Load::Ready(snapshot) => {
                    let mut cpu = 0;
                    let mut memory = 0;
                    for status in self.metrics[index].values() {
                        if let MetricStatus::Available(metrics) = status {
                            cpu += usize::from(metrics.cpu_percent.is_some());
                            memory += usize::from(metrics.memory_bytes.is_some());
                        }
                    }
                    let total = snapshot.units.len();
                    let more = if snapshot.truncated { "+" } else { "" };
                    format!("{label}  CPU {cpu}/{total}{more}  ·  RAM {memory}/{total}{more}")
                }
            };
            text(
                canvas,
                theme,
                &summary,
                full(42. + index as f32 * 16., 16.),
                12.,
                c.foreground,
            );
        }
        let caption = if !self.elapsed.is_zero() {
            format!(
                "Trend {} s{}",
                self.elapsed.as_secs(),
                if self.samples.is_some() { "…" } else { "" }
            )
        } else if self.samples.is_some() {
            "Collecting trend…".to_owned()
        } else {
            "… pending  ·  — unavailable".to_owned()
        };
        let note = full(74., 16.);
        text(canvas, theme, &caption, note, 11., c.muted);
        if !self.elapsed.is_zero() || self.samples.is_some() {
            let hints = Rect::new(
                note.x + note.width * 0.48,
                note.y,
                note.width * 0.52,
                note.height,
            );
            text(
                canvas,
                theme,
                "… pending  ·  — unavailable",
                hints,
                11.,
                c.muted,
            );
        }
        draw::fill_rounded_rect(canvas, full(HEADING, 25.), c.selection, 5.);
        for (i, title) in HEADINGS.iter().enumerate() {
            let cell = Self::cell(full(HEADING, 25.), i);
            let label = self.sort.filter(|sort| sort.column == i).map_or_else(
                || title.to_string(),
                |sort| format!("{title} {}", if sort.descending { "↓" } else { "↑" }),
            );
            if self.focus == Focus::Heading(i) {
                draw::stroke_rounded_rect(canvas, cell, c.emphasis, 4., 2.);
            }
            let inset = Rect::new(cell.x + 9., cell.y, cell.width - 11., cell.height);
            text(canvas, theme, &label, inset, 12., c.accent);
        }

        if self.rows().next().is_none() {
            let pending = self.scopes.iter().enumerate().any(|(i, scope)| {
                (self.filter == 0 || i + 1 == self.filter) && matches!(scope, Load::Pending(_))
            });
            let label = if pending {
                "Reading service managers…"
            } else {
                let available = self.scopes.iter().enumerate().any(|(i, scope)| {
                    (self.filter == 0 || i + 1 == self.filter) && matches!(scope, Load::Ready(_))
                });
                if available {
                    "No running services in the available results"
                } else {
                    "Service inventory unavailable"
                }
            };
            text(canvas, theme, label, full(TOP, ROW), 14., c.muted);
        }
        let rows: Vec<_> = self.rows().collect();
        let table = self.table(&rows, view.height);
        let offset = self.offset.clamp(0., table.limit());
        let raster = hyprdeck_core::popup::raster_rect(view);
        let Some(mut clip) = Pixmap::new(raster.width.round() as u32, raster.height.round() as u32)
        else {
            return;
        };
        for (index, unit) in rows.iter().enumerate() {
            let y = table.y(index) - offset;
            if y >= view.height {
                break;
            }
            let selected = table.open.is_some_and(|(row, _)| row == index);
            if let Some((_, height)) = table.open.filter(|(row, _)| *row == index)
                && y + ROW + height > 0.
            {
                self.paint_details(
                    &mut clip,
                    theme,
                    Rect::new(0., y + ROW, view.width, height),
                    unit,
                );
            }
            if y + ROW <= 0. {
                continue;
            }
            let row = Rect::new(0., y, view.width, ROW - 3.);
            draw::fill_rounded_rect(
                &mut clip,
                row,
                if selected {
                    c.selection
                } else if index % 2 == 0 {
                    c.surface
                } else {
                    c.background
                },
                5.,
            );
            if self.hover == Some(index) {
                draw::paint_hover_with_ink(&mut clip, row, c.accent, 5.);
            }
            if selected || (self.focus == Focus::List && index == self.cursor) {
                draw::stroke_rounded_rect(&mut clip, row, c.emphasis, 5., 2.);
            }
            let metrics = self.unit_metrics(unit);
            let missing = self.missing(unit);
            let cpu = if matches!(self.status(unit), Some(MetricStatus::Ended)) {
                "Ended".to_owned()
            } else {
                cpu_text(metrics.cpu_percent, missing)
            };
            let memory = memory_text(metrics.memory_bytes, missing);
            for (i, value) in [unit.name.as_str(), unit.scope.label(), &cpu, &memory]
                .into_iter()
                .enumerate()
            {
                let cell = Self::cell(row, i);
                let left = if i == 0 {
                    text(
                        &mut clip,
                        theme,
                        if selected { "▾" } else { "▸" },
                        Rect::new(cell.x + 6., cell.y, 14., cell.height),
                        11.,
                        if selected { c.emphasis } else { c.muted },
                    );
                    22.
                } else {
                    9.
                };
                let inset = Rect::new(cell.x + left, cell.y, cell.width - left - 2., cell.height);
                text(
                    &mut clip,
                    theme,
                    value,
                    inset,
                    if i == 0 { 14. } else { 12. },
                    match i {
                        0 => c.foreground,
                        2 if metrics.cpu_percent.is_some_and(|value| value >= 50.) => c.emphasis,
                        2 if metrics.cpu_percent.is_some_and(|value| value > 0.) => c.accent,
                        3 if metrics.memory_bytes.is_some_and(|value| value > 0) => c.accent,
                        _ => c.muted,
                    },
                );
            }
        }
        if table.limit() > 0. {
            let thumb = (view.height * view.height / table.y(rows.len()))
                .max(12.)
                .min(view.height);
            let y = (view.height - thumb) * offset / table.limit();
            draw::fill_rounded_rect(
                &mut clip,
                Rect::new(view.width - 3., y, 3., thumb),
                c.separator,
                1.,
            );
        }
        canvas.draw_pixmap(
            raster.x.round() as i32,
            raster.y.round() as i32,
            clip.as_ref(),
            &tiny_skia::PixmapPaint::default(),
            tiny_skia::Transform::identity(),
            None,
        );
    }

    fn handle_event(&mut self, event: &InputEvent, bounds: Rect) -> PopupEventResult {
        let mut show_details = false;
        match *event {
            InputEvent::KeyPress { key: 0xff1b, .. } => return PopupEventResult::Close,
            InputEvent::KeyPress {
                key: 0xff09 | 0xfe20,
                modifiers,
            } => {
                self.move_focus(
                    modifiers & keymod::SHIFT != 0
                        || matches!(*event, InputEvent::KeyPress { key: 0xfe20, .. }),
                );
            }
            InputEvent::KeyPress {
                key: 0xff0d | 0xff8d | 0x20,
                ..
            } => match self.focus {
                Focus::Button(i) => self.activate_button(i),
                Focus::Heading(i) => self.sort_by(i),
                Focus::List => {
                    self.select(self.cursor);
                    show_details = true;
                }
            },
            InputEvent::KeyPress {
                key: key @ (0xff52 | 0xff54 | 0xff50 | 0xff57 | 0xff55 | 0xff56),
                ..
            } => {
                self.focus = Focus::List;
                self.cursor = match key {
                    0xff52 => self.cursor.saturating_sub(1),
                    0xff54 => self.cursor + 1,
                    0xff50 => 0,
                    0xff57 => self.rows().count().saturating_sub(1),
                    0xff55 => self
                        .cursor
                        .saturating_sub(((Self::view(bounds).height / ROW) as usize).max(1)),
                    _ => self.cursor + ((Self::view(bounds).height / ROW) as usize).max(1),
                };
            }
            InputEvent::MouseRelease {
                x,
                y,
                button: MouseButton::Left,
            } => {
                let point = Point::new(x, y);
                if let Some(i) =
                    (0..BUTTONS.len()).find(|&i| Self::button(bounds, i).contains(point))
                {
                    self.focus = Focus::Button(i);
                    self.activate_button(i);
                } else if let Some(i) = (0..HEADINGS.len()).find(|&i| {
                    Self::cell(
                        Rect::new(
                            bounds.x + INSET,
                            bounds.y + HEADING,
                            bounds.width - 2. * INSET,
                            25.,
                        ),
                        i,
                    )
                    .contains(point)
                }) {
                    self.focus = Focus::Heading(i);
                    self.sort_by(i);
                } else if let Some(index) = self.hit(bounds, point) {
                    self.focus = Focus::List;
                    self.select(index);
                    show_details = true;
                } else {
                    return PopupEventResult::Ignored;
                }
            }
            InputEvent::MouseMove { x, y } => {
                let next = self.hit(bounds, Point::new(x, y));
                return if std::mem::replace(&mut self.hover, next) == next {
                    PopupEventResult::Ignored
                } else {
                    PopupEventResult::Handled
                };
            }
            InputEvent::Scroll { dy, .. } if dy.is_finite() && dy != 0. => {
                let rows: Vec<_> = self.rows().collect();
                let table = self.table(&rows, Self::view(bounds).height);
                let next = (self.offset + dy.signum() * 2. * ROW).clamp(0., table.limit());
                if next == self.offset {
                    return PopupEventResult::Ignored;
                }
                let cursor = if table.y(self.cursor) + ROW <= next
                    || table.y(self.cursor) >= next + table.height
                {
                    table
                        .hit(next)
                        .or(table.open.map(|(index, _)| index))
                        .unwrap_or(0)
                } else {
                    self.cursor
                };
                self.offset = next;
                self.cursor = cursor;
                self.hover = None;
                return PopupEventResult::Handled;
            }
            _ => return PopupEventResult::Ignored,
        }
        if self.focus == Focus::List {
            self.ensure_cursor(bounds, show_details);
        }
        PopupEventResult::Handled
    }

    fn pointer_left(&mut self) -> bool {
        self.hover.take().is_some()
    }

    fn update(&mut self) -> bool {
        let old_detail_height = self.detail_height();
        let details_changed = self.details.update();
        let mut updates = Vec::new();
        let mut ended = false;
        if let Some(sweep) = &mut self.samples {
            loop {
                match sweep.updates.try_recv() {
                    Ok(update) => updates.push(update),
                    Err(tokio::sync::mpsc::error::TryRecvError::Disconnected) => {
                        ended = true;
                        break;
                    }
                    Err(tokio::sync::mpsc::error::TryRecvError::Empty) => break,
                }
            }
        }
        let scopes_pending = self
            .scopes
            .iter()
            .any(|scope| matches!(scope, Load::Pending(_)));
        if updates.is_empty() && !scopes_pending && !details_changed {
            if ended {
                self.samples = None;
            }
            return self.start_sweep() || ended || details_changed;
        }
        let rows: Vec<_> = self.rows().collect();
        let mut old = self.table(&rows, self.viewport.get());
        if let Some((_, height)) = &mut old.open {
            *height = old_detail_height;
        }
        let focused = rows.get(self.cursor).map(|unit| (*unit).clone());
        let visible_open = old.open.filter(|(index, _)| {
            let y = old.y(*index);
            y + ROW > self.offset && y < self.offset + old.height
        });
        let anchor = visible_open
            .map(|(index, _)| index)
            .or_else(|| old.hit(self.offset))
            .or(old.open.map(|(index, _)| index))
            .and_then(|index| {
                rows.get(index)
                    .map(|unit| ((*unit).clone(), old.y(index) - self.offset))
            });
        let scopes_changed = self
            .scopes
            .iter_mut()
            .fold(false, |changed, scope| scope.update() | changed);
        let progress = !updates.is_empty();
        for update in updates {
            self.elapsed = self.elapsed.max(update.elapsed);
            for ((scope, name), status) in update.rows {
                self.metrics[Self::scope_index(scope)].insert(name, status);
            }
        }
        if ended {
            self.samples = None;
        }
        let rows: Vec<_> = self.rows().collect();
        let new = self.table(&rows, self.viewport.get());
        let locate = |target: &Unit| {
            rows.iter()
                .position(|unit| unit.scope == target.scope && unit.name == target.name)
        };
        let cursor = focused.as_ref().and_then(locate).unwrap_or(self.cursor);
        let mut offset = anchor
            .and_then(|(unit, y)| locate(&unit).map(|index| new.y(index) - y))
            .unwrap_or(self.offset)
            .clamp(0., new.limit());
        if visible_open.is_some()
            && let Some((index, _)) = new.open
        {
            offset = new.reveal(offset, index, true);
        }
        self.cursor = cursor;
        self.offset = offset;
        self.hover = None;
        let started = self.start_sweep();
        started || progress || ended || details_changed || scopes_changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accordion_offsets_keep_details_out_of_the_next_rows_hit_region() {
        let table = Table {
            rows: 4,
            open: Some((1, 160.)),
            height: 240.,
        };
        assert_eq!(table.y(2), 228.);
        assert_eq!(table.hit(67.), Some(1));
        assert_eq!(table.hit(68.), None);
        assert_eq!(table.hit(227.), None);
        assert_eq!(table.hit(228.), Some(2));
        assert_eq!(table.hit(table.y(4)), None);
    }

    #[test]
    fn revealing_the_last_row_and_its_details_is_bounded_on_tall_and_short_outputs() {
        let mut table = Table {
            rows: 40,
            open: Some((39, 180.)),
            height: 300.,
        };
        let y = table.reveal(0., 39, true);
        assert_eq!(y, table.limit());
        assert!(table.y(39) >= y && table.y(40) <= y + table.height);
        table.height = 130.;
        assert_eq!(table.reveal(0., 39, true), table.y(39));
    }

    #[test]
    fn small_positive_readings_do_not_look_like_zero() {
        assert_eq!(cpu_text(Some(0.), "—"), "0.0%");
        assert_eq!(cpu_text(Some(0.01), "—"), "<0.1%");
        assert_eq!(cpu_text(None, "…"), "…");
        assert_eq!(memory_text(Some(0), "—"), "0 B");
        assert_eq!(memory_text(Some(1), "—"), "<0.1 MiB");
        assert_eq!(memory_text(Some(20 * 1_073_741_824), "—"), "20.0 GiB");
        assert_eq!(memory_text(None, "—"), "—");
    }

    #[test]
    fn numeric_sort_preserves_zero_and_keeps_unavailable_last_in_both_directions() {
        for descending in [false, true] {
            assert_eq!(compare_metric(Some(0.), None, descending), Ordering::Less);
        }
        assert_eq!(compare_metric(Some(0.), Some(2.), true), Ordering::Greater);
        assert_eq!(compare_metric(Some(0.), Some(2.), false), Ordering::Less);
    }
}

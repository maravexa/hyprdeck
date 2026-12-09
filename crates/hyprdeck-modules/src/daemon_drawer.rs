//! Compact persistent-app cards with optional process and window details.
use std::collections::BTreeMap;
use std::sync::{Arc, OnceLock};

use chrono::{Local, TimeZone};
use hyprdeck_core::{
    Action, InputEvent, MouseButton, Pixmap, Point, PopupContent, PopupEventResult, Rect, Size,
    ThemeContext,
};

use crate::render_utils as draw;

use super::{App, Details, DrawerSnapshot, ProcessGroup, Status, tray};

const HEADER: f32 = 53.;
const CARD: f32 = 58.;
const GAP: f32 = 8.;
const INSET: f32 = 12.;
const DETAILS: f32 = 150.;
const GROUP: f32 = 26.;

struct Identity {
    key: String,
    name: String,
    icon: Option<Arc<image::RgbaImage>>,
}

impl Identity {
    fn from_app(app: &App) -> Self {
        Self {
            key: app
                .tray
                .as_ref()
                .map_or_else(|| app.class.clone(), |item| item.key()),
            name: app.name.clone(),
            icon: app.icon.clone(),
        }
    }
}
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
enum GroupKey {
    // First bool sorts HyprDeck's zero alias first, without disturbing native
    // numeric/special workspace IDs or the exact window addresses.
    Workspace(bool, i32),
    Detached,
    Offline,
}

struct CardRow {
    index: usize,
    group: GroupKey,
    address: Option<String>,
    focused: bool,
    bounds: Rect,
}

enum Row {
    Label(String, Rect),
    App(CardRow),
}

impl Row {
    fn rect(&self) -> Rect {
        match self {
            Self::Label(_, rect) => *rect,
            Self::App(row) => row.bounds,
        }
    }

    fn scroll_by(&mut self, scroll: f32) {
        let rect = match self {
            Self::Label(_, rect) => rect,
            Self::App(row) => &mut row.bounds,
        };
        rect.y -= scroll;
    }
}

pub(super) struct DaemonDrawer {
    identities: Vec<Identity>,
    source: DrawerSnapshot,
    sampled: Vec<Details>,
    expanded: Option<(String, GroupKey)>,
    cursor: Option<Point>,
    scroll: f32,
    uptime_minute: Option<u64>,
}

impl DaemonDrawer {
    pub(super) fn new(apps: &[App], source: DrawerSnapshot) -> Self {
        let mut sampled = source.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if sampled.len() != apps.len() || sampled.iter().any(|d| d.app.name.is_empty()) {
            sampled = apps
                .iter()
                .cloned()
                .map(|app| Details {
                    status: app.status.clone(),
                    app,
                    ..Default::default()
                })
                .collect();
        }
        let identities = sampled.iter().map(|d| Identity::from_app(&d.app)).collect();
        Self {
            identities,
            source,
            sampled,
            expanded: None,
            cursor: None,
            scroll: 0.,
            uptime_minute: None,
        }
    }

    fn is_expanded(&self, i: usize, group: GroupKey) -> bool {
        self.expanded
            .as_ref()
            .is_some_and(|(key, selected)| *selected == group && key == &self.identities[i].key)
    }

    fn layout_raw(&self, bounds: Rect) -> (Vec<Row>, f32) {
        type Entries = Vec<(usize, Option<String>, bool)>;
        let mut groups: BTreeMap<GroupKey, (String, Entries)> = BTreeMap::new();
        for (i, details) in self.sampled.iter().enumerate() {
            if details.targets.is_empty() {
                let (key, label) = match details.status {
                    Status::Stopped => (GroupKey::Offline, "Offline pins"),
                    _ => (GroupKey::Detached, "Detached apps"),
                };
                groups
                    .entry(key)
                    .or_insert_with(|| (label.into(), Vec::new()))
                    .1
                    .push((i, None, false));
            } else {
                for target in &details.targets {
                    let key = GroupKey::Workspace(target.id != 10, target.id);
                    groups
                        .entry(key)
                        .or_insert_with(|| (format!("Workspace {}", target.label), Vec::new()))
                        .1
                        .push((i, Some(target.address.clone()), target.focused));
                }
            }
        }
        let mut y = bounds.y + HEADER + 3.;
        let x = bounds.x + INSET;
        let width = (bounds.width - 2. * INSET - 4.).max(1.);
        let mut rows = Vec::new();
        for (group, (label, entries)) in groups {
            rows.push(Row::Label(label, Rect::new(x, y, width, GROUP)));
            y += GROUP;
            for (index, address, focused) in entries {
                let height = CARD
                    + if self.is_expanded(index, group) {
                        DETAILS
                    } else {
                        0.
                    };
                rows.push(Row::App(CardRow {
                    index,
                    group,
                    address,
                    focused,
                    bounds: Rect::new(x, y, width, height),
                }));
                y += height + GAP;
            }
        }
        (rows, (y - bounds.y - bounds.height).max(0.))
    }

    fn maximum_scroll(&self, bounds: Rect) -> f32 {
        self.layout_raw(bounds).1
    }

    fn rows(&self, bounds: Rect) -> Vec<Row> {
        let (mut rows, limit) = self.layout_raw(bounds);
        let scroll = self.scroll.min(limit);
        for row in &mut rows {
            row.scroll_by(scroll);
        }
        rows
    }
}

fn process_times(process: &ProcessGroup) -> Option<(String, String)> {
    static HZ: OnceLock<Option<f64>> = OnceLock::new();
    let hz = (*HZ.get_or_init(|| {
        // SAFETY: sysconf takes a POSIX selector constant, does not dereference
        // pointers or mutate Rust-owned state, and returns a scalar.
        let hz = unsafe { nix::libc::sysconf(nix::libc::_SC_CLK_TCK) };
        (hz > 0).then_some(hz as f64)
    }))?;
    let boot_uptime: f64 = std::fs::read_to_string("/proc/uptime")
        .ok()?
        .split_ascii_whitespace()
        .next()?
        .parse()
        .ok()?;
    let elapsed = boot_uptime - process.start_ticks as f64 / hz;
    if !elapsed.is_finite() || elapsed < 0. {
        return None;
    }
    let current = Local::now().timestamp();
    let start = Local
        .timestamp_opt(current.checked_sub(elapsed as i64)?, 0)
        .single()?;
    let minutes = elapsed as u64 / 60;
    let uptime = if minutes == 0 {
        "< 1 min".into()
    } else if minutes < 60 {
        format!("{minutes} min")
    } else if minutes < 1440 {
        format!("{}h {}m", minutes / 60, minutes % 60)
    } else {
        format!("{}d {}h", minutes / 1440, minutes % 1440 / 60)
    };
    Some((start.format("%b %d · %H:%M").to_string(), uptime))
}

fn status_text(status: &Status) -> &'static str {
    match status {
        Status::Stopped => "Not running",
        Status::Background => "Running in background",
        Status::Window { focused: true, .. } => "Window focused",
        Status::Window { focused: false, .. } => "Window available",
    }
}

fn focus_button(card: Rect) -> Rect {
    Rect::new(
        card.x + 12.,
        card.y + card.height - 32.,
        (card.width - 24.).min(126.),
        24.,
    )
}

impl PopupContent for DaemonDrawer {
    fn desired_size(&self, _: &ThemeContext) -> Size {
        Size::new(412., 712.)
    }
    fn presentation_scale(&self) -> f32 {
        1.
    }

    fn render(&self, canvas: &mut Pixmap, theme: &ThemeContext, bounds: Rect) {
        let colors = &theme.colors.drawer;
        let fg = colors.foreground;
        let font = &theme.fonts.family;
        let text = |canvas: &mut Pixmap, value: &str, rect: Rect, size, ink| {
            draw::draw_text_ellipsis(canvas, value, rect, font, size, ink);
        };
        draw::fill_rect(
            canvas,
            bounds,
            draw::dim_color(colors.background, 235. / 255.),
        );
        let scale = hyprdeck_core::popup::raster_scale();
        let top = (HEADER * scale).round() as u32;
        let Some(mut clip) = Pixmap::new(canvas.width(), canvas.height().saturating_sub(top))
        else {
            return;
        };
        for row in self.rows(bounds) {
            let page_card = row.rect();
            if page_card.y + page_card.height <= bounds.y + HEADER
                || page_card.y >= bounds.y + bounds.height
            {
                continue;
            }
            let card = Rect::new(
                page_card.x - bounds.x,
                page_card.y - bounds.y - HEADER,
                page_card.width,
                page_card.height,
            );
            let hovering = self
                .cursor
                .is_some_and(|p| p.y >= bounds.y + HEADER && page_card.contains(p));
            let Row::App(row) = row else {
                match row {
                    Row::Label(label, _) => text(
                        &mut clip,
                        &label,
                        card.inset(0., 5., 0., 4.),
                        12.,
                        colors.accent,
                    ),
                    Row::App(_) => unreachable!(),
                }
                continue;
            };
            let i = row.index;
            let details = &self.sampled[i];
            let item = &self.identities[i];
            let expanded = self.is_expanded(i, row.group);
            let accent = if details.status == Status::Stopped {
                colors.muted
            } else {
                colors.accent
            };
            draw::fill_rounded_rect(&mut clip, card, colors.surface, 7.);
            if hovering {
                hyprdeck_core::render::paint_hover(&mut clip, card, colors.accent, 7.);
            } else if expanded {
                draw::stroke_rounded_rect(
                    &mut clip,
                    card.inset(0.5, 0.5, 0.5, 0.5),
                    colors.separator,
                    7.,
                    1.,
                );
            }
            let icon = Rect::new(card.x + 11., card.y + 11., 36., 36.);
            if let Some(image) = &item.icon {
                let (w, h) = image.dimensions();
                let fit = (icon.width / w.max(1) as f32).min(icon.height / h.max(1) as f32);
                let (w, h) = (w as f32 * fit, h as f32 * fit);
                let center = icon.center();
                draw::draw_image(
                    &mut clip,
                    image,
                    Rect::new(center.x - w / 2., center.y - h / 2., w, h),
                    if details.status == Status::Stopped {
                        0.56
                    } else {
                        1.
                    },
                );
            } else {
                draw::draw_text_centered_bold(
                    &mut clip,
                    &item
                        .name
                        .chars()
                        .next()
                        .unwrap_or('?')
                        .to_uppercase()
                        .to_string(),
                    icon,
                    font,
                    19.,
                    accent,
                );
            }
            let header_width = (card.width - 96.).max(1.);
            text(
                &mut clip,
                &item.name,
                Rect::new(card.x + 58., card.y + 8., header_width, 23.),
                17.,
                fg,
            );
            text(
                &mut clip,
                if row.address.is_some() {
                    if row.focused {
                        "Window focused"
                    } else {
                        "Window available"
                    }
                } else {
                    status_text(&details.status)
                },
                Rect::new(card.x + 58., card.y + 32., header_width, 18.),
                12.,
                accent,
            );
            draw::draw_text_centered(
                &mut clip,
                if expanded { "−" } else { "+" },
                Rect::new(card.x + card.width - 34., card.y + 13., 26., 26.),
                font,
                18.,
                colors.muted,
            );
            if !expanded {
                continue;
            }
            let mut lines = Vec::new();
            if let Some(process) = &details.process {
                lines.push(format!(
                    "Process: {}  ·  Oldest matching PID: {}",
                    process.name, process.pid
                ));
                if let Some((start, uptime)) = process_times(process) {
                    lines.push(format!("Started: {start}  ·  Uptime: {uptime}"));
                }
                lines.push(format!("Matching processes: {}", process.count));
            } else if details.status != Status::Stopped {
                lines.push("No matching local process metadata".into());
            } else {
                lines.push("No window or matching local process".into());
            }
            if details.windows > 0 {
                lines.push(format!(
                    "Windows: {}  ·  Workspaces: {}",
                    details.windows,
                    details.workspaces.join(", ")
                ));
            }
            if details.windows == 0 && details.status != Status::Stopped {
                lines.push("No open window".into());
            }
            if details.app.tray.is_some() {
                lines.push("Registered desktop tray item".into());
            }
            for (line, value) in lines.iter().enumerate() {
                text(
                    &mut clip,
                    value,
                    Rect::new(
                        card.x + 12.,
                        card.y + 61. + 19. * line as f32,
                        (card.width - 24.).max(1.),
                        18.,
                    ),
                    12.,
                    fg,
                );
            }
            if row.address.is_some() || details.app.tray.is_some() {
                let button = focus_button(card);
                draw::fill_rounded_rect(&mut clip, button, colors.selection, 5.);
                draw::draw_text_centered(
                    &mut clip,
                    if row.address.is_some() {
                        "Focus window"
                    } else {
                        "Activate tray app"
                    },
                    button,
                    font,
                    12.,
                    fg,
                );
            }
        }
        let limit = self.maximum_scroll(bounds);
        if limit > 0. {
            let viewport = (bounds.height - HEADER).max(1.);
            let thumb = (viewport * viewport / (viewport + limit))
                .max(14.)
                .min(viewport);
            draw::fill_rounded_rect(
                &mut clip,
                Rect::new(
                    bounds.width - 8.,
                    (viewport - thumb) * (self.scroll / limit).clamp(0., 1.),
                    3.,
                    thumb,
                ),
                colors.separator,
                1.5,
            );
        }
        canvas.draw_pixmap(
            0,
            top as i32,
            clip.as_ref(),
            &tiny_skia::PixmapPaint::default(),
            tiny_skia::Transform::identity(),
            None,
        );
        draw::draw_text(
            canvas,
            "Apps",
            Rect::new(
                bounds.x + 16.,
                bounds.y + 8.,
                (bounds.width - 32.).max(1.),
                36.,
            ),
            font,
            22.,
            fg,
        );
    }

    fn handle_event(&mut self, event: &InputEvent, bounds: Rect) -> PopupEventResult {
        match *event {
            InputEvent::KeyPress { key: 0xff1b, .. } => PopupEventResult::Close,
            InputEvent::Scroll { dy, .. } if dy.is_finite() && dy != 0. => {
                let next = (self.scroll + dy.signum() * 47.).clamp(0., self.maximum_scroll(bounds));
                if next == self.scroll {
                    return PopupEventResult::Ignored;
                }
                self.scroll = next;
                PopupEventResult::Handled
            }
            InputEvent::KeyPress {
                key: key @ (0xff50 | 0xff57 | 0xff55 | 0xff56),
                ..
            } => {
                let limit = self.maximum_scroll(bounds);
                let page = (bounds.height - HEADER - 12.).max(35.);
                self.scroll = match key {
                    0xff50 => 0.,
                    0xff57 => limit,
                    0xff55 => (self.scroll - page).max(0.),
                    _ => (self.scroll + page).min(limit),
                };
                PopupEventResult::Handled
            }
            InputEvent::MouseRelease {
                x,
                y,
                button: MouseButton::Left,
            } if x >= bounds.x + bounds.width - 12.
                && y >= bounds.y + HEADER
                && self.maximum_scroll(bounds) > 0. =>
            {
                let progress =
                    ((y - bounds.y - HEADER) / (bounds.height - HEADER).max(1.)).clamp(0., 1.);
                self.scroll = progress * self.maximum_scroll(bounds);
                PopupEventResult::Handled
            }
            InputEvent::MouseMove { x, y } => {
                let point = Point::new(x, y);
                let next = (y >= bounds.y + HEADER).then_some(point);
                if self.cursor.map(|p| (p.x, p.y)) == next.map(|p| (p.x, p.y)) {
                    return PopupEventResult::Ignored;
                }
                self.cursor = next;
                PopupEventResult::Handled
            }
            InputEvent::MouseRelease {
                x,
                y,
                button: MouseButton::Left,
            } if y >= bounds.y + HEADER => {
                let point = Point::new(x, y);
                let clicked = self
                    .rows(bounds)
                    .into_iter()
                    .find(|row| row.rect().contains(point));
                match clicked {
                    Some(Row::App(row)) => {
                        let i = row.index;
                        if self.is_expanded(i, row.group) {
                            if focus_button(row.bounds).contains(point) {
                                if let Some(address) = row.address {
                                    return PopupEventResult::Action(Action::HyprDispatch {
                                        dispatch: format!("focuswindow address:0x{address}"),
                                    });
                                }
                                if let Some(item) = &self.sampled[i].app.tray {
                                    tray::activate(item);
                                    return PopupEventResult::Handled;
                                }
                            }
                            self.expanded = None;
                        } else {
                            self.expanded = Some((self.identities[i].key.clone(), row.group));
                        }
                    }
                    _ => return PopupEventResult::Ignored,
                }
                self.scroll = self.scroll.min(self.maximum_scroll(bounds));
                PopupEventResult::Handled
            }
            _ => PopupEventResult::Ignored,
        }
    }

    fn update(&mut self) -> bool {
        let next = self.source.lock().unwrap_or_else(|e| e.into_inner());
        let minute = self
            .expanded
            .as_ref()
            .map(|_| Local::now().timestamp().max(0) as u64 / 60);
        let mut changed = minute != self.uptime_minute;
        if *next != self.sampled && next.iter().all(|d| !d.app.name.is_empty()) {
            self.identities = next.iter().map(|d| Identity::from_app(&d.app)).collect();
            self.sampled.clone_from(&next);
            self.expanded = self.expanded.take().filter(|(key, group)| {
                self.identities
                    .iter()
                    .position(|identity| &identity.key == key)
                    .is_some_and(|i| {
                        let details = &self.sampled[i];
                        match group {
                            GroupKey::Workspace(_, id) => {
                                details.targets.iter().any(|t| t.id == *id)
                            }
                            GroupKey::Detached => {
                                details.targets.is_empty() && details.status != Status::Stopped
                            }
                            GroupKey::Offline => {
                                details.targets.is_empty() && details.status == Status::Stopped
                            }
                        }
                    })
            });
            changed = true;
        }
        self.uptime_minute = minute;
        changed
    }

    fn pointer_left(&mut self) -> bool {
        self.cursor.take().is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::daemon_bar::WorkspaceTarget;

    fn app(class: &str, status: Status) -> App {
        App {
            name: class.into(),
            class: class.into(),
            status,
            ..Default::default()
        }
    }

    fn target(id: i32, label: &str, address: &str) -> WorkspaceTarget {
        WorkspaceTarget {
            id,
            label: label.into(),
            address: address.into(),
            focused: false,
        }
    }

    fn click(drawer: &mut DaemonDrawer, point: Point, area: Rect) -> PopupEventResult {
        drawer.handle_event(
            &InputEvent::MouseRelease {
                x: point.x,
                y: point.y,
                button: MouseButton::Left,
            },
            area,
        )
    }

    #[test]
    fn workspace_groups_focus_their_own_window_and_detached_apps_stay_separate() {
        let example = app(
            "Example",
            Status::Window {
                address: "aa".into(),
                focused: false,
            },
        );
        let background = app("Background tray", Status::Background);
        let offline = app("Offline pin", Status::Stopped);
        let details = |app: App, targets| Details {
            status: app.status.clone(),
            app,
            targets,
            ..Default::default()
        };
        let source: DrawerSnapshot = Default::default();
        *source.lock().unwrap() = vec![
            details(
                example.clone(),
                vec![target(1, "1", "aa"), target(10, "0", "bb")],
            ),
            details(background.clone(), vec![]),
            details(offline.clone(), vec![]),
        ];
        let mut drawer = DaemonDrawer::new(&[example, background, offline], source.clone());
        let area = Rect::new(0., 0., 412., 700.);
        let rows = drawer.rows(area);
        let groups = rows
            .iter()
            .filter_map(|row| match row {
                Row::Label(name, _) => Some(name.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(
            groups,
            [
                "Workspace 0",
                "Workspace 1",
                "Detached apps",
                "Offline pins"
            ]
        );
        assert!(matches!(rows.last(), Some(Row::App(_))));
        let compact = drawer.rows(area)[1].rect();
        assert_eq!(compact.height, CARD);
        assert!(matches!(
            click(&mut drawer, compact.center(), area),
            PopupEventResult::Handled
        ));
        let expanded = drawer.rows(area)[1].rect();
        assert_eq!(expanded.height, CARD + DETAILS);
        assert!(
            matches!(click(&mut drawer, focus_button(expanded).center(), area),
            PopupEventResult::Action(Action::HyprDispatch { dispatch }) if dispatch == "focuswindow address:0xbb")
        );
        source.lock().unwrap()[0].targets.remove(1);
        assert!(drawer.update());
        assert!(
            drawer.expanded.is_none(),
            "a vanished workspace target clears stale expansion"
        );
        let Row::App(row) = &drawer.rows(area)[1] else {
            panic!("missing workspace card");
        };
        assert_eq!(row.address.as_deref(), Some("aa"));
    }
}

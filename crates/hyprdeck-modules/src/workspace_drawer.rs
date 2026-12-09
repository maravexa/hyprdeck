//! Live window switcher, with workspace sections and stable keyboard cycling.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Mutex};

use hyprdeck_core::ipc::event::{HyprState, WindowInfo};
use hyprdeck_core::module::keymod;
use hyprdeck_core::{
    Action, EventResult, InputEvent, ModuleConfigSchema, MouseButton, PanelModule, Pixmap, Point,
    PopupContent, PopupEventResult, Rect, Size, ThemeContext, UpdateContext,
};

use crate::{icon_utils, render_utils as draw, window_preview::PreviewSession};

pub const ID: &str = "workspace_drawer";
pub const APPS_GROUP: &str = "apps";
pub const DAEMONS_VIEW: &str = "daemons";
const TABS: f32 = 44.;
const TOP: f32 = 51.;
const GROUP: f32 = 29.;
const ROW: f32 = 48.;
const PREVIEW_ROW: f32 = 84.;
const PREVIEW_WIDTH: f32 = 120.;
const MARGIN: f32 = 12.;
const MAX_QUERY_CHARS: usize = 160;

#[derive(Clone, Default, PartialEq, Eq)]
struct Snapshot {
    windows: Vec<WindowInfo>,
    names: BTreeMap<i32, String>,
    active_workspace: i32,
    active_window: Option<String>,
}

fn clean_line(s: &str, max: usize) -> String {
    s.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .filter(|c| !c.is_control())
        .take(max)
        .collect()
}

fn window_icon(class: &str) -> Option<image::RgbaImage> {
    // A mutable window class is not a trusted filesystem path.
    if class.contains(['/', '\\']) || matches!(class, "" | "." | "..") {
        return None;
    }
    icon_utils::load_window_icon(class, 64)
}

fn address(s: &str) -> Option<&str> {
    let s = s.strip_prefix("0x").unwrap_or(s);
    (!s.is_empty() && s.len() <= 32 && s.bytes().all(|b| b.is_ascii_hexdigit())).then_some(s)
}

impl Snapshot {
    fn from_hypr(state: &HyprState) -> Self {
        let mut have = HashSet::new();
        let windows = state
            .windows
            .iter()
            .filter_map(|w| {
                let addr = address(&w.address)?.to_ascii_lowercase();
                if !have.insert(addr.clone()) {
                    return None;
                }
                let mut w = w.clone();
                w.address = addr;
                w.title = clean_line(&w.title, 240);
                w.class = clean_line(&w.class, 128);
                Some(w)
            })
            .collect();
        Self {
            windows,
            names: state
                .workspaces
                .iter()
                .map(|w| (w.id, w.name.clone()))
                .collect(),
            active_workspace: state.active_workspace,
            active_window: state
                .active_window
                .as_ref()
                .and_then(|w| address(&w.address).map(str::to_ascii_lowercase)),
        }
    }

    fn name(&self, id: i32) -> String {
        match self.names.get(&id).filter(|s| !s.is_empty()) {
            Some(s) if s == &id.to_string() => {
                format!(
                    "Workspace {}",
                    crate::workspaces::workspace_number_label(id)
                )
            }
            Some(s) => format!("Workspace {}", s.trim_start_matches("special:")),
            None => format!(
                "Workspace {}",
                crate::workspaces::workspace_number_label(id)
            ),
        }
    }
}

/// Square top-bar trigger; the existing numbered workspace module remains untouched.
#[derive(Default)]
pub struct WorkspaceDrawerModule {
    shared: Arc<Mutex<Snapshot>>,
    pins: Vec<String>,
}

impl WorkspaceDrawerModule {
    pub fn new() -> Self {
        Self::default()
    }
}

impl WorkspaceDrawerModule {
    pub(crate) fn with_pins(config: crate::daemon_bar::DaemonBarConfig) -> Self {
        Self {
            pins: crate::daemon_bar::app_classes(&config.apps),
            ..Self::default()
        }
    }
}

impl PanelModule for WorkspaceDrawerModule {
    fn id(&self) -> &str {
        ID
    }
    fn desired_size(&self, theme: &ThemeContext) -> Size {
        Size::new(theme.icon_slot_size, theme.icon_slot_size)
    }
    fn update(&mut self, ctx: &UpdateContext<'_>) -> bool {
        let mut state = self.shared.lock().unwrap_or_else(|e| e.into_inner());
        let next = Snapshot::from_hypr(ctx.hypr_state);
        if *state != next {
            *state = next;
        }
        false // The top-bar glyph itself is stateless.
    }
    fn render(&self, canvas: &mut Pixmap, theme: &ThemeContext, bounds: Rect) {
        let icon = draw::icon_content_rect(bounds, theme.icon_padding);
        draw::draw_menu_icon(canvas, icon, theme.colors.foreground);
    }
    fn handle_event(&mut self, _: &InputEvent, _: Rect) -> EventResult {
        EventResult::Ignored
    }
    fn config_schema(&self) -> ModuleConfigSchema {
        ModuleConfigSchema {
            module_id: ID.into(),
            fields: Vec::new(),
        }
    }
    fn has_popup(&self) -> bool {
        true
    }
    fn popup_group(&self) -> Option<&str> {
        Some(APPS_GROUP)
    }

    fn popup_can_retarget(&self) -> bool {
        true
    }

    fn popup_content(&self) -> Option<Box<dyn PopupContent>> {
        let mut apps = WorkspaceDrawer::new(self.shared.clone());
        apps.pins.clone_from(&self.pins);
        apps.sync_persistent(true);
        Some(Box::new(AppsDrawer {
            apps,
            daemons: None,
            tab_hover: None,
            tab_focus: false,
        }))
    }
}

struct AppsDrawer {
    apps: WorkspaceDrawer,
    daemons: Option<crate::daemons::DaemonsDrawer>,
    tab_hover: Option<usize>,
    tab_focus: bool,
}

impl AppsDrawer {
    fn body(bounds: Rect) -> Rect {
        Rect::new(
            bounds.x,
            bounds.y + TABS,
            bounds.width,
            (bounds.height - TABS).max(0.),
        )
    }

    fn tab(bounds: Rect, i: usize) -> Rect {
        let width = ((bounds.width - 30.) / 2.).max(1.);
        Rect::new(
            bounds.x + 12. + i as f32 * (width + 6.),
            bounds.y + 8.,
            width,
            29.,
        )
    }

    fn switch(&mut self, daemons: bool) {
        if daemons && self.daemons.is_none() {
            // Stop window preview work while the service view owns the drawer.
            self.apps.previews = None;
            self.daemons = Some(crate::daemons::DaemonsDrawer::open());
        } else if !daemons && self.daemons.take().is_some() {
            self.apps.previews = PreviewSession::start();
            self.apps.sync();
        }
    }
}

impl PopupContent for AppsDrawer {
    fn desired_size(&self, _: &ThemeContext) -> Size {
        Size::new(440., 588.)
    }
    fn presentation_scale(&self) -> f32 {
        1.
    }
    fn view_key(&self) -> Option<&str> {
        Some(if self.daemons.is_some() {
            DAEMONS_VIEW
        } else {
            APPS_GROUP
        })
    }
    fn select_view(&mut self, view: &str) -> bool {
        match view {
            DAEMONS_VIEW => self.switch(true),
            APPS_GROUP => self.switch(false),
            _ => return false,
        }
        true
    }
    fn render(&self, canvas: &mut Pixmap, theme: &ThemeContext, bounds: Rect) {
        let colors = &theme.colors.drawer;
        draw::fill_rect(
            canvas,
            Rect::new(bounds.x, bounds.y, bounds.width, TABS),
            colors.background,
        );
        for (i, label) in ["Apps", "Daemons"].into_iter().enumerate() {
            let selected = (i == 1) == self.daemons.is_some();
            let tab = Self::tab(bounds, i);
            let ink = draw::paint_control(
                canvas,
                tab,
                theme,
                if selected {
                    draw::ControlRole::Selected
                } else {
                    draw::ControlRole::Secondary
                },
                self.tab_hover == Some(i),
                selected && self.tab_focus,
            );
            draw::draw_text_centered(canvas, label, tab, &theme.fonts.family, 20., ink);
        }
        match &self.daemons {
            Some(drawer) => drawer.render(canvas, theme, Self::body(bounds)),
            None => self.apps.render(canvas, theme, Self::body(bounds)),
        }
    }
    fn handle_event(&mut self, event: &InputEvent, bounds: Rect) -> PopupEventResult {
        if let InputEvent::KeyPress {
            key: 0xff09,
            modifiers,
        } = *event
            && modifiers & keymod::CTRL != 0
        {
            self.switch(self.daemons.is_none());
            self.tab_focus = true;
            return PopupEventResult::Handled;
        }
        if let InputEvent::MouseRelease {
            x,
            y,
            button: MouseButton::Left,
        } = *event
            && let Some(i) = (0..2).find(|&i| Self::tab(bounds, i).contains(Point::new(x, y)))
        {
            self.switch(i == 1);
            self.tab_focus = false;
            return PopupEventResult::Handled;
        }
        let tabs_changed = match *event {
            InputEvent::MouseMove { x, y } => {
                let hovered = (0..2).find(|&i| Self::tab(bounds, i).contains(Point::new(x, y)));
                std::mem::replace(&mut self.tab_hover, hovered) != hovered
            }
            InputEvent::KeyPress { .. } | InputEvent::MouseRelease { .. } => {
                std::mem::take(&mut self.tab_focus)
            }
            _ => false,
        };
        let result = match &mut self.daemons {
            Some(drawer) => drawer.handle_event(event, Self::body(bounds)),
            None => self.apps.handle_event(event, Self::body(bounds)),
        };
        if tabs_changed && matches!(result, PopupEventResult::Ignored) {
            PopupEventResult::Handled
        } else {
            result
        }
    }
    fn update(&mut self) -> bool {
        match &mut self.daemons {
            Some(drawer) => drawer.update(),
            None => self.apps.update(),
        }
    }
    fn pointer_left(&mut self) -> bool {
        let hover_changed = self.tab_hover.take().is_some();
        let body_changed = match &mut self.daemons {
            Some(drawer) => drawer.pointer_left(),
            None => self.apps.pointer_left(),
        };
        hover_changed || body_changed
    }
}

#[derive(Clone, PartialEq)]
struct PersistentApp {
    class: String,
    name: String,
    tray: Option<crate::status_tray::Item>,
}

struct App {
    name: String,
    icon: Option<image::RgbaImage>,
}

enum Entry {
    Header(i32),
    Window(usize),
    PersistentHeader,
    Persistent(usize),
}

struct WorkspaceDrawer {
    shared: Arc<Mutex<Snapshot>>,
    snapshot: Snapshot,
    apps: HashMap<String, App>,
    query: String,
    order: Vec<String>,
    selected: Option<String>,
    hover: Option<String>,
    scroll: f32,
    reveal_selection: bool,
    previews: Option<PreviewSession>,
    preview_revision: u64,
    pins: Vec<String>,
    persistent: Vec<PersistentApp>,
    tray_snapshot: Vec<crate::status_tray::Item>,
}

impl WorkspaceDrawer {
    fn new(shared: Arc<Mutex<Snapshot>>) -> Self {
        let snapshot = shared.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let selected = snapshot.active_window.clone().or_else(|| {
            snapshot
                .windows
                .iter()
                .find(|w| w.is_focused)
                .map(|w| w.address.clone())
        });
        let mut me = Self {
            shared,
            snapshot,
            selected,
            apps: HashMap::new(),
            query: String::new(),
            order: Vec::new(),
            hover: None,
            scroll: 0.,
            reveal_selection: true,
            previews: PreviewSession::start(),
            preview_revision: 0,
            pins: Vec::new(),
            persistent: Vec::new(),
            tray_snapshot: Vec::new(),
        };
        me.sync();
        if me.selected.is_none() {
            me.selected = me.order.first().cloned();
        }
        me
    }

    fn sync(&mut self) {
        let mut classes = HashSet::new();
        for w in &self.snapshot.windows {
            classes.insert(&w.class);
            self.apps.entry(w.class.clone()).or_insert_with(|| App {
                name: crate::window_list::application_label(&w.class),
                icon: window_icon(&w.class),
            });
        }
        self.apps.retain(|class, _| classes.contains(class));
        let mut next: Vec<_> = self.snapshot.windows.iter().collect();
        next.sort_by_key(|w| {
            (
                w.workspace_id != 10,
                w.workspace_id != self.snapshot.active_workspace,
                w.workspace_id,
                &w.address,
            )
        });
        let live: HashSet<_> = next.iter().map(|w| w.address.as_str()).collect();
        self.order.retain(|a| live.contains(a.as_str()));
        let previous: HashSet<_> = self.order.iter().cloned().collect();
        self.order.extend(
            next.into_iter()
                .filter(|w| !previous.contains(&w.address))
                .map(|w| w.address.clone()),
        );
        let zero: HashSet<_> = self
            .snapshot
            .windows
            .iter()
            .filter(|w| w.workspace_id == 10)
            .map(|w| w.address.as_str())
            .collect();
        // A window that appeared or moved to zero joins its front block while
        // respecting the existing relative switcher order of the other rows.
        self.order.sort_by_key(|a| !zero.contains(a.as_str()));
        if self
            .selected
            .as_ref()
            .is_some_and(|a| !live.contains(a.as_str()))
        {
            self.selected = None;
        }
    }

    fn matches(&self, w: &WindowInfo) -> bool {
        if self.query.is_empty() {
            return true;
        }
        let haystack = format!(
            "{} {} {} {}",
            w.class,
            w.title,
            self.apps[&w.class].name,
            self.snapshot.name(w.workspace_id)
        )
        .to_lowercase();
        self.query
            .split_whitespace()
            .all(|word| haystack.contains(&word.to_lowercase()))
    }

    fn sync_persistent(&mut self, windows_changed: bool) -> bool {
        let tray = crate::status_tray::snapshot();
        if !windows_changed && tray == self.tray_snapshot {
            return false;
        }
        let mut items: Vec<_> = self
            .pins
            .iter()
            .map(|class| PersistentApp {
                class: class.clone(),
                name: icon_utils::window_app_name(class)
                    .unwrap_or(class)
                    .to_owned(),
                tray: None,
            })
            .collect();
        for item in &tray {
            let class = if !item.id.is_empty() {
                &item.id
            } else {
                &item.comm
            };
            if let Some(pin) = items
                .iter_mut()
                .find(|known| !known.class.is_empty() && known.class.eq_ignore_ascii_case(class))
            {
                if pin.tray.is_none() {
                    pin.tray = Some(item.clone());
                }
            } else {
                let name = if item.title.is_empty() {
                    class
                } else {
                    &item.title
                };
                if !name.is_empty() {
                    items.push(PersistentApp {
                        class: class.to_owned(),
                        name: clean_line(name, 100),
                        tray: Some(item.clone()),
                    });
                }
            }
        }
        items.retain(|item| {
            !self.snapshot.windows.iter().any(|window| {
                (!item.class.is_empty() && window.class.eq_ignore_ascii_case(&item.class))
                    || window.class.eq_ignore_ascii_case(&item.name)
                    || item.tray.as_ref().is_some_and(|tray| {
                        !tray.comm.is_empty() && window.class.eq_ignore_ascii_case(&tray.comm)
                    })
            })
        });
        let changed = self.persistent != items;
        if changed {
            self.persistent = items;
        }
        self.tray_snapshot = tray;
        changed
    }

    fn entries(&self) -> Vec<Entry> {
        let mut grouped = BTreeMap::new();
        let windows: HashMap<&str, (usize, &WindowInfo)> = self
            .snapshot
            .windows
            .iter()
            .enumerate()
            .map(|(i, w)| (w.address.as_str(), (i, w)))
            .collect();
        for a in &self.order {
            let Some(&(i, w)) = windows.get(a.as_str()) else {
                continue;
            };
            if self.matches(w) {
                grouped
                    .entry((
                        w.workspace_id != 10,
                        w.workspace_id != self.snapshot.active_workspace,
                        w.workspace_id,
                    ))
                    .or_insert_with(Vec::new)
                    .push(i);
            }
        }
        let mut entries: Vec<_> = grouped
            .into_iter()
            .flat_map(|((_, _, id), indices)| {
                std::iter::once(Entry::Header(id)).chain(indices.into_iter().map(Entry::Window))
            })
            .collect();
        let persistent: Vec<_> = self
            .persistent
            .iter()
            .enumerate()
            .filter_map(|(i, item)| {
                let name = format!("{} {}", item.name, item.class).to_lowercase();
                self.query
                    .split_whitespace()
                    .all(|word| name.contains(&word.to_lowercase()))
                    .then_some(Entry::Persistent(i))
            })
            .collect();
        if !persistent.is_empty() {
            entries.push(Entry::PersistentHeader);
            entries.extend(persistent);
        }
        entries
    }

    fn tab(&mut self, reverse: bool, visual: bool) {
        let choices: Vec<&str> = if visual {
            self.entries()
                .into_iter()
                .filter_map(|entry| match entry {
                    Entry::Window(i) => Some(self.snapshot.windows[i].address.as_str()),
                    _ => None,
                })
                .collect()
        } else {
            let filtered: HashSet<_> = self
                .snapshot
                .windows
                .iter()
                .filter(|w| self.matches(w))
                .map(|w| w.address.as_str())
                .collect();
            self.order
                .iter()
                .map(String::as_str)
                .filter(|a| filtered.contains(a))
                .collect()
        };
        if choices.is_empty() {
            self.selected = None;
            return;
        }
        let i = self
            .selected
            .as_deref()
            .and_then(|a| choices.iter().position(|b| *b == a));
        let n = choices.len();
        let i = match (i, reverse) {
            (Some(i), true) => (i + n - 1) % n,
            (Some(i), false) => (i + 1) % n,
            (None, true) => n - 1,
            (None, false) => 0,
        };
        self.selected = Some(choices[i].to_string());
        self.reveal_selection = true;
    }

    fn commit(&self, addr: &str) -> PopupEventResult {
        // Revalidate against live state, including a close event since the previous frame.
        let live = self.shared.lock().unwrap_or_else(|e| e.into_inner());
        if address(addr).is_some() && live.windows.iter().any(|w| w.address == addr) {
            PopupEventResult::Action(Action::HyprDispatch {
                dispatch: format!("focuswindow address:0x{addr}"),
            })
        } else {
            PopupEventResult::Close
        }
    }

    fn row_height(&self, bounds: Rect) -> f32 {
        if self.previews.is_some() && bounds.width >= 300. {
            PREVIEW_ROW
        } else {
            ROW
        }
    }

    fn max_scroll(&self, bounds: Rect, entries: &[Entry]) -> f32 {
        let content: f32 = entries
            .iter()
            .map(|item| entry_height(item, self.row_height(bounds)))
            .sum();
        (content - (bounds.height - TOP - MARGIN)).max(0.)
    }

    fn offset(&self, bounds: Rect, entries: &[Entry]) -> f32 {
        let max = self.max_scroll(bounds, entries);
        let mut offset = self.scroll.clamp(0., max);
        if self.reveal_selection
            && let Some(address) = self.selected.as_deref()
        {
            let mut y = 0.;
            for entry in entries {
                if let Entry::Window(i) = entry
                    && self.snapshot.windows[*i].address == address
                {
                    let visible = (bounds.height - TOP - MARGIN).max(self.row_height(bounds));
                    offset = offset
                        .clamp((y + self.row_height(bounds) - visible).max(0.), y)
                        .min(max);
                    break;
                }
                y += entry_height(entry, self.row_height(bounds));
            }
        }
        offset
    }

    fn positions<'a>(
        &'a self,
        bounds: Rect,
        entries: &'a [Entry],
    ) -> impl Iterator<Item = (&'a Entry, Rect)> {
        let start = bounds.y + TOP;
        let end = bounds.y + bounds.height - MARGIN;
        let mut y = start - self.offset(bounds, entries);
        entries.iter().filter_map(move |entry| {
            let h = entry_height(entry, self.row_height(bounds));
            let r = Rect::new(bounds.x + MARGIN, y, bounds.width - 2. * MARGIN, h);
            y += h;
            (r.y >= start - 0.1 && r.y + h <= end + 0.1).then_some((entry, r))
        })
    }

    fn hit(&self, bounds: Rect, p: Point) -> Option<String> {
        self.positions(bounds, &self.entries())
            .find_map(|(entry, r)| {
                if let Entry::Window(i) = entry
                    && r.contains(p)
                {
                    return Some(self.snapshot.windows[*i].address.clone());
                }
                None
            })
    }

    fn on_query_change(&mut self) {
        self.selected = self.entries().into_iter().find_map(|item| match item {
            Entry::Window(i) => Some(self.snapshot.windows[i].address.clone()),
            _ => None,
        });
        self.scroll = 0.;
        self.hover = None;
        self.reveal_selection = true;
    }
}

fn entry_height(entry: &Entry, row: f32) -> f32 {
    match entry {
        Entry::Header(_) | Entry::PersistentHeader => GROUP,
        Entry::Persistent(_) => ROW,
        Entry::Window(_) => row,
    }
}

fn text_key(key: u32) -> Option<char> {
    match key {
        0x20..=0x7e | 0xa0..=0xff => char::from_u32(key),
        0x01000100..=0x0110ffff => char::from_u32(key & 0x00ffffff),
        _ => None,
    }
    .filter(|c| !c.is_control())
}

impl PopupContent for WorkspaceDrawer {
    fn desired_size(&self, _: &ThemeContext) -> Size {
        Size::new(412., 712.)
    }
    fn presentation_scale(&self) -> f32 {
        1.
    }

    fn render(&self, canvas: &mut Pixmap, theme: &ThemeContext, bounds: Rect) {
        draw::fill_rect(
            canvas,
            bounds,
            crate::render_utils::dim_color(theme.colors.drawer.background, 235. / 255.),
        );
        let font = &theme.fonts.family;
        let search = Rect::new(
            bounds.x + MARGIN,
            bounds.y + 8.,
            bounds.width - 2. * MARGIN,
            35.,
        );
        draw::fill_rounded_rect(
            canvas,
            search,
            crate::render_utils::dim_color(theme.colors.drawer.surface, 235. / 255.),
            5.,
        );
        draw::stroke_rounded_rect(
            canvas,
            search.inset(0.5, 0.5, 0.5, 0.5),
            theme.colors.drawer.separator,
            5.,
            1.,
        );
        let (query, ink) = if self.query.is_empty() {
            ("Filter running apps…", theme.colors.drawer.muted)
        } else {
            (self.query.as_str(), theme.colors.drawer.foreground)
        };
        draw::draw_text_ellipsis(
            canvas,
            query,
            search.inset(0., 10., 0., 10.),
            font,
            14.,
            ink,
        );
        let entries = self.entries();
        if let Some(previews) = &self.previews {
            previews.visible(if self.row_height(bounds) == PREVIEW_ROW {
                self.positions(bounds, &entries)
                    .filter_map(|(row, _)| match row {
                        Entry::Window(i) => Some(self.snapshot.windows[*i].address.clone()),
                        _ => None,
                    })
                    .collect()
            } else {
                Vec::new()
            });
        }
        if entries.is_empty() {
            let note = if self.query.is_empty() {
                "No running apps."
            } else {
                "No matching windows."
            };
            draw::draw_text(
                canvas,
                note,
                Rect::new(search.x + 4., bounds.y + TOP, search.width, ROW),
                font,
                14.,
                theme.colors.drawer.muted,
            );
            return;
        }
        for (entry, r) in self.positions(bounds, &entries) {
            match entry {
                Entry::Header(id) => {
                    let color = if *id == self.snapshot.active_workspace {
                        theme.colors.drawer.accent
                    } else {
                        theme.colors.drawer.muted
                    };
                    draw::draw_text_ellipsis(
                        canvas,
                        &self.snapshot.name(*id),
                        r.inset(0., 5., 0., 5.),
                        font,
                        13.,
                        color,
                    );
                }
                Entry::PersistentHeader => {
                    draw::draw_text(
                        canvas,
                        "Persistent apps",
                        r,
                        font,
                        13.,
                        theme.colors.drawer.accent,
                    );
                }
                Entry::Persistent(i) => {
                    let app = &self.persistent[*i];
                    draw::fill_rounded_rect(
                        canvas,
                        r.inset(2., 0., 2., 0.),
                        theme.colors.drawer.surface,
                        5.,
                    );
                    draw::draw_text_ellipsis(
                        canvas,
                        &app.name,
                        r.inset(0., 10., 0., 10.),
                        font,
                        14.,
                        theme.colors.drawer.foreground,
                    );
                }
                Entry::Window(i) => {
                    let w = &self.snapshot.windows[*i];
                    let meta = &self.apps[&w.class];
                    let selected = self.selected.as_deref() == Some(&w.address);
                    let card = r.inset(2., 0., 2., 0.);
                    draw::paint_control(
                        canvas,
                        card,
                        theme,
                        if selected {
                            draw::ControlRole::Selected
                        } else {
                            draw::ControlRole::Secondary
                        },
                        self.hover.as_deref() == Some(&w.address),
                        selected && self.hover.is_none(),
                    );
                    let icon = Rect::new(r.x + 9., r.center().y - 15., 30., 30.);
                    let is_preview = r.height == PREVIEW_ROW;
                    if is_preview {
                        let tile = Rect::new(
                            r.x + r.width - PREVIEW_WIDTH - 6.,
                            r.y + 6.,
                            PREVIEW_WIDTH,
                            r.height - 12.,
                        );
                        draw::fill_rounded_rect(
                            canvas,
                            tile,
                            crate::render_utils::dim_color(
                                theme.colors.drawer.background,
                                235. / 255.,
                            ),
                            4.,
                        );
                        if let Some(img) = self.previews.as_ref().and_then(|p| p.get(&w.address)) {
                            let scale = (tile.width / img.width() as f32)
                                .min(tile.height / img.height() as f32);
                            let (width, height) =
                                (img.width() as f32 * scale, img.height() as f32 * scale);
                            draw::draw_image(
                                canvas,
                                &img,
                                Rect::new(
                                    tile.center().x - width / 2.,
                                    tile.center().y - height / 2.,
                                    width,
                                    height,
                                ),
                                1.,
                            );
                        } else {
                            draw::draw_text_centered(
                                canvas,
                                "No preview",
                                tile,
                                font,
                                11.,
                                theme.colors.drawer.muted,
                            );
                        }
                    }
                    if let Some(img) = &meta.icon {
                        let ratio = (icon.width / img.width() as f32)
                            .min(icon.height / img.height() as f32);
                        let (width, height) =
                            (img.width() as f32 * ratio, img.height() as f32 * ratio);
                        draw::draw_image(
                            canvas,
                            img,
                            Rect::new(
                                icon.center().x - width / 2.,
                                icon.center().y - height / 2.,
                                width,
                                height,
                            ),
                            1.,
                        );
                    } else {
                        draw::draw_menu_icon(
                            canvas,
                            icon.inset(3., 3., 3., 3.),
                            theme.colors.drawer.muted,
                        );
                    }
                    let label = Rect::new(
                        r.x + 48.,
                        r.center().y - 21.,
                        r.width - 61. - if is_preview { PREVIEW_WIDTH } else { 0. },
                        20.,
                    );
                    let detail = Rect::new(label.x, label.y + 20., label.width, 19.);
                    draw::draw_text_ellipsis(
                        canvas,
                        &meta.name,
                        label,
                        font,
                        15.,
                        theme.colors.drawer.foreground,
                    );
                    if !w.title.trim().is_empty()
                        && !w.title.trim().eq_ignore_ascii_case(&meta.name)
                    {
                        draw::draw_text_ellipsis(
                            canvas,
                            &w.title,
                            detail,
                            font,
                            12.,
                            theme.colors.drawer.muted,
                        );
                    }
                }
            }
        }
    }

    fn update(&mut self) -> bool {
        let next = self
            .shared
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let new_revision = self.previews.as_ref().map_or(0, PreviewSession::revision);
        let changed = std::mem::replace(&mut self.preview_revision, new_revision) != new_revision;
        if self.snapshot == next {
            return self.sync_persistent(false) || changed;
        }
        self.snapshot = next;
        self.sync();
        self.sync_persistent(true);
        self.hover = None;
        if self.selected.is_none() {
            self.tab(false, true);
        }
        true
    }

    fn pointer_left(&mut self) -> bool {
        self.hover.take().is_some()
    }

    fn handle_event(&mut self, event: &InputEvent, bounds: Rect) -> PopupEventResult {
        match *event {
            InputEvent::KeyPress { key: 0xff1b, .. } => return PopupEventResult::Close,
            InputEvent::KeyPress {
                key: 0xff09 | 0xfe20,
                modifiers,
            } => {
                self.tab(modifiers & keymod::SHIFT != 0, false);
            }
            InputEvent::KeyPress {
                key: 0xff52 | 0xff54,
                ..
            } => {
                self.tab(
                    matches!(*event, InputEvent::KeyPress { key: 0xff52, .. }),
                    true,
                );
            }
            InputEvent::KeyPress {
                key: 0xff0d | 0xff8d,
                ..
            } => {
                if let Some(a) = self.selected.as_deref() {
                    return self.commit(a);
                }
                return PopupEventResult::Close;
            }
            InputEvent::KeyPress {
                key: 0xff08,
                modifiers,
            } => {
                if modifiers & keymod::CTRL != 0 {
                    self.query.clear();
                } else {
                    self.query.pop();
                }
                self.on_query_change();
            }
            InputEvent::KeyPress { key, modifiers }
                if modifiers & (keymod::LOGO | keymod::ALT | keymod::CTRL) == 0 =>
            {
                let Some(character) = text_key(key) else {
                    return PopupEventResult::Ignored;
                };
                if self.query.chars().count() < MAX_QUERY_CHARS {
                    self.query.push(character);
                }
                self.on_query_change();
            }
            InputEvent::MouseMove { x, y } => {
                self.hover = self.hit(bounds, Point::new(x, y));
            }
            InputEvent::MouseRelease {
                x,
                y,
                button: MouseButton::Left,
            } => {
                let point = Point::new(x, y);
                if let Some(item) =
                    self.positions(bounds, &self.entries())
                        .find_map(|(entry, row)| match entry {
                            Entry::Persistent(i) if row.contains(point) => {
                                self.persistent[*i].tray.as_ref()
                            }
                            _ => None,
                        })
                {
                    crate::status_tray::activate(item);
                    return PopupEventResult::Handled;
                }
                if let Some(a) = self.hit(bounds, Point::new(x, y)) {
                    return self.commit(&a);
                }
                return PopupEventResult::Ignored;
            }
            InputEvent::Scroll { dy, .. } if dy.is_finite() && dy != 0. => {
                let entries = self.entries();
                self.scroll = (self.offset(bounds, &entries)
                    + dy.signum() * self.row_height(bounds))
                .clamp(0., self.max_scroll(bounds, &entries));
                self.reveal_selection = false;
                self.hover = None;
            }
            _ => return PopupEventResult::Ignored,
        }
        PopupEventResult::Handled
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn win(a: &str, class: &str, title: &str, workspace_id: i32) -> WindowInfo {
        WindowInfo {
            address: a.into(),
            title: title.into(),
            class: class.into(),
            workspace_id,
            is_focused: a == "aa",
            is_fullscreen: false,
            is_urgent: false,
        }
    }

    fn drawer(windows: Vec<WindowInfo>) -> WorkspaceDrawer {
        let snap = Snapshot {
            windows,
            active_workspace: 1,
            active_window: Some("aa".into()),
            ..Default::default()
        };
        WorkspaceDrawer::new(Arc::new(Mutex::new(snap)))
    }

    #[test]
    fn top_bar_reuses_the_original_nine_square_grid() {
        let mut picture = Pixmap::new(30, 30).unwrap();
        let mut original = Pixmap::new(30, 30).unwrap();
        let bounds = Rect::new(0., 0., 30., 30.);
        let theme = crate::tests::icon_theme(30.);
        WorkspaceDrawerModule::new().render(&mut picture, &theme, bounds);
        draw::draw_menu_icon(
            &mut original,
            draw::icon_content_rect(bounds, theme.icon_padding),
            theme.colors.foreground,
        );
        assert_eq!(picture.data(), original.data());
        let filled = |x, y| picture.pixel(x, y).unwrap().alpha() > 127;
        let midlines = |horizontal| {
            (0..30)
                .filter(|&p| {
                    if horizontal {
                        filled(p, 15)
                    } else {
                        filled(15, p)
                    }
                })
                .fold((0, None), |(count, last), p| {
                    (count + u32::from(last != p.checked_sub(1)), Some(p))
                })
                .0
        };
        assert_eq!(midlines(true), 3);
        assert_eq!(midlines(false), 3);
    }

    #[test]
    fn zero_stays_first_when_a_window_arrives_after_other_workspaces() {
        let mut panel = drawer(vec![
            win("aa", "firefox", "One", 1),
            win("bb", "kate", "Two", 2),
        ]);
        panel
            .shared
            .lock()
            .unwrap()
            .windows
            .push(win("cc", "konsole", "Zero", 10));
        panel.update();
        let headers: Vec<_> = panel
            .entries()
            .into_iter()
            .filter_map(|entry| match entry {
                Entry::Header(id) => Some(id),
                _ => None,
            })
            .collect();
        assert_eq!(headers, [10, 1, 2]);
        assert_eq!(panel.order, ["cc", "aa", "bb"]);
        assert_eq!(panel.selected.as_deref(), Some("aa"));
    }

    #[test]
    fn cycle_is_stable_across_authoritative_focus_and_row_updates() {
        let mut panel = drawer(vec![
            win("aa", "firefox", "One", 1),
            win("bb", "konsole", "Two", 1),
            win("cc", "kate", "Three", 2),
        ]);
        panel.tab(false, false);
        assert_eq!(panel.selected.as_deref(), Some("bb"));
        {
            let mut shared = panel.shared.lock().unwrap();
            shared.windows.reverse();
            shared.active_workspace = 2;
            shared.active_window = Some("cc".into());
            shared.windows.push(win("dd", "gimp", "Four", 3));
        }
        panel.update();
        panel.tab(false, false);
        assert_eq!(panel.selected.as_deref(), Some("cc"));
        panel.tab(false, false);
        assert_eq!(panel.selected.as_deref(), Some("dd"));
        panel.tab(false, false);
        assert_eq!(panel.selected.as_deref(), Some("aa"));
        panel.tab(true, false);
        assert_eq!(panel.selected.as_deref(), Some("dd"));
    }

    #[test]
    fn filter_finds_app_title_workspace_and_unicode_then_commits_the_exact_window() {
        let mut panel = drawer(vec![
            win("aa", "firefox", "Web", 1),
            win("bb", "kate", "Café project", 2),
        ]);
        let bounds = Rect::new(0., 0., 412., 728.);
        for c in "CAFÉ workspace 2".chars() {
            panel.handle_event(
                &InputEvent::KeyPress {
                    key: c as u32,
                    modifiers: 0,
                },
                bounds,
            );
        }
        assert!(matches!(
            &panel.entries()[..],
            [Entry::Header(2), Entry::Window(1)]
        ));
        let result = panel.handle_event(
            &InputEvent::KeyPress {
                key: 0xff0d,
                modifiers: keymod::LOGO,
            },
            bounds,
        );
        assert!(
            matches!(result, PopupEventResult::Action(Action::HyprDispatch{dispatch}) if dispatch=="focuswindow address:0xbb")
        );
        panel
            .shared
            .lock()
            .unwrap()
            .windows
            .retain(|w| w.address != "bb");
        assert!(matches!(panel.commit("bb"), PopupEventResult::Close));
        assert!(matches!(panel.commit("a,exec"), PopupEventResult::Close));
    }

    #[test]
    fn pointer_belongs_to_visible_rows_and_scroll_reveals_later_workspaces() {
        let mut panel = drawer(vec![
            win("aa", "firefox", "A", 1),
            win("bb", "kate", "B", 2),
            win("cc", "gimp", "C", 3),
        ]);
        let bounds = Rect::new(0., 0., 412., 200.);
        assert!(
            panel
                .hit(bounds, Point::new(50., TOP + GROUP + ROW / 2.))
                .is_some()
        );
        assert!(
            !panel
                .positions(bounds, &panel.entries())
                .any(|(e, _)| matches!(e, Entry::Window(2)))
        );
        for _ in 0..8 {
            panel.handle_event(&InputEvent::Scroll { dx: 0., dy: 1. }, bounds);
        }
        assert!(
            panel
                .positions(bounds, &panel.entries())
                .any(|(e, _)| matches!(e, Entry::Window(2)))
        );
    }
}

#[cfg(test)]
#[test]
fn drawer_workspace_zero_preserves_custom_names() {
    let mut snapshot = Snapshot::default();
    assert_eq!(snapshot.name(10), "Workspace 0");
    snapshot.names.insert(10, "10".into());
    assert_eq!(snapshot.name(10), "Workspace 0");
    snapshot.names.insert(10, "Recording".into());
    assert_eq!(snapshot.name(10), "Workspace Recording");
}

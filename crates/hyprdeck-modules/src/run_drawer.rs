//! App-only Run drawer backed by installed freedesktop desktop entries.

use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    env, fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver, SyncSender},
};

use hyprdeck_core::{
    Action, InputEvent, MouseButton, Pixmap, Point, PopupContent, PopupEventResult, Rect, Size,
    ThemeContext, module::keymod,
};
use unicode_segmentation::UnicodeSegmentation as _;

use crate::{icon_utils, render_utils as draw};

const WIDTH: f32 = 412.;
const HEADER: f32 = 102.;
const MARGIN: f32 = 12.;
const ROW: f32 = 54.;
const GAP: f32 = 5.;

#[derive(Debug)]
struct App {
    id: String,
    name: String,
    description: String,
    aliases: String,
    search_name: String,
    icon: String,
    file: String,
}

impl App {
    fn action(&self) -> Action {
        // GIO implements Exec field codes, quoting, Desktop Entry activation
        // and terminal applications. The user's text is never a command.
        Action::Exec {
            command: "gio".to_owned(),
            args: vec!["launch".to_owned(), self.file.clone()],
        }
    }
}

fn data_roots() -> Vec<PathBuf> {
    let home = env::var_os("HOME").map(PathBuf::from);
    let user = env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| home.as_ref().map(|h| h.join(".local/share")));
    let dirs = env::var_os("XDG_DATA_DIRS")
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    let mut roots: Vec<_> = user.into_iter().collect();
    roots.extend(env::split_paths(&dirs).filter(|p| p.is_absolute()));
    // Flatpak exports may be missing from a manually started panel's env.
    roots.extend(
        home.iter()
            .map(|h| h.join(".local/share/flatpak/exports/share")),
    );
    roots.push(PathBuf::from("/var/lib/flatpak/exports/share"));
    roots.push(PathBuf::from("/var/lib/snapd/desktop"));
    roots
        .into_iter()
        .filter(|p| p.is_absolute())
        .map(|p| p.join("applications"))
        .collect()
}

fn walk_entries(root: &Path, base: &Path, depth: u8, files: &mut Vec<(String, PathBuf)>) {
    if depth > 8 {
        return;
    }
    let Ok(entries) = fs::read_dir(root) else {
        return;
    };
    for e in entries.flatten() {
        let path = e.path();
        if e.file_type().is_ok_and(|t| t.is_dir()) {
            walk_entries(&path, base, depth + 1, files);
        } else if path.extension().is_some_and(|ext| ext == "desktop")
            && path.is_file()
            && let Ok(relative) = path.strip_prefix(base)
            && let Some(id) = relative.to_str()
        {
            files.push((id.replace('/', "-"), path));
        }
    }
}

fn locale_names() -> Vec<String> {
    let locale = ["LC_ALL", "LC_MESSAGES", "LANG"]
        .into_iter()
        .find_map(|key| env::var(key).ok().filter(|s| !s.is_empty()))
        .unwrap_or_default();
    let (main, variant) = locale.split_once('@').unwrap_or((&locale, ""));
    let main = main.split('.').next().unwrap_or(main);
    let lang = main.split('_').next().unwrap_or(main);
    let mut locales = Vec::new();
    if !variant.is_empty() {
        locales.push(format!("{main}@{variant}"));
    }
    if main != lang {
        locales.push(main.into());
    }
    if !variant.is_empty() && main != lang {
        locales.push(format!("{lang}@{variant}"));
    }
    if !lang.is_empty() {
        locales.push(lang.into());
    }
    locales
}

fn desktop_values(contents: &str) -> HashMap<&str, &str> {
    let mut group = false;
    let mut fields = HashMap::new();
    for line in contents.lines() {
        let line = line.trim_start_matches('\u{feff}').trim();
        if line.starts_with('[') {
            if group {
                break;
            }
            group = line == "[Desktop Entry]";
        } else if group
            && !line.starts_with('#')
            && let Some((key, value)) = line.split_once('=')
        {
            fields.entry(key.trim()).or_insert(value);
        }
    }
    fields
}

fn display_value(value: &str) -> String {
    let mut result = String::new();
    let mut it = value.chars();
    while let Some(c) = it.next() {
        let c = if c == '\\' {
            match it.next() {
                Some('s' | 'n' | 'r' | 't') => ' ',
                Some(c) => c,
                None => '\\',
            }
        } else {
            c
        };
        if !c.is_control() {
            result.push(c);
        }
    }
    result.trim().to_owned()
}

fn localized(fields: &HashMap<&str, &str>, key: &str, locales: &[String]) -> String {
    locales
        .iter()
        .find_map(|lang| fields.get(format!("{key}[{lang}]").as_str()))
        .or_else(|| fields.get(key))
        .map_or_else(String::new, |s| display_value(s))
}

fn can_exec(cmd: &str) -> bool {
    let executable = |p: &Path| {
        p.metadata()
            .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    };
    let path = Path::new(cmd);
    if path.is_absolute() {
        executable(path)
    } else if path.components().count() == 1 {
        env::var_os("PATH").is_some_and(|dirs| {
            env::split_paths(&dirs)
                .filter(|p| p.is_absolute())
                .any(|p| executable(&p.join(path)))
        })
    } else {
        false
    }
}

fn discover(roots: &[PathBuf], locales: &[String], desktops: &[&str]) -> Vec<App> {
    let mut seen = HashSet::new();
    let mut result = Vec::new();
    for root in roots {
        let mut files = Vec::new();
        walk_entries(root, root, 0, &mut files);
        files.sort();
        for (id, file) in files {
            // The first desktop ID wins even if its entry is a Hidden tombstone.
            if !seen.insert(id.clone()) || file.metadata().is_ok_and(|f| f.len() > 1024 * 1024) {
                continue;
            }
            let Ok(source) = fs::read_to_string(&file) else {
                continue;
            };
            let f = desktop_values(&source);
            let get = |key| f.get(key).copied().unwrap_or_default().trim();
            let any_desktop = |list: &str| list.split(';').any(|d| desktops.contains(&d));
            if get("Type") != "Application"
                || get("Hidden") == "true"
                || get("NoDisplay") == "true"
                || (!get("OnlyShowIn").is_empty() && !any_desktop(get("OnlyShowIn")))
                || any_desktop(get("NotShowIn"))
                || (!get("TryExec").is_empty() && !can_exec(get("TryExec")))
                || (get("Exec").is_empty() && get("DBusActivatable") != "true")
            {
                continue;
            }
            let Some(file) = file.to_str().map(str::to_owned) else {
                continue;
            };
            let name = localized(&f, "Name", locales);
            if name.is_empty() {
                continue;
            }
            let generic = localized(&f, "GenericName", locales);
            let description = localized(&f, "Comment", locales);
            let aliases = format!(
                "{id} {generic} {description} {}",
                localized(&f, "Keywords", locales)
            )
            .to_lowercase();
            result.push(App {
                id,
                search_name: name.to_lowercase(),
                name,
                description: if description.is_empty() {
                    generic
                } else {
                    description
                },
                aliases,
                icon: display_value(get("Icon")),
                file,
            });
        }
    }
    result.sort_by(|a, b| (&a.search_name, &a.id).cmp(&(&b.search_name, &b.id)));
    result
}

fn query_results(apps: &[App], query: &str) -> Vec<usize> {
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        return (0..apps.len()).collect();
    }
    let terms: Vec<_> = query.split_whitespace().collect();
    let mut result: Vec<_> = apps
        .iter()
        .enumerate()
        .filter_map(|(i, app)| {
            if !terms
                .iter()
                .all(|t| app.search_name.contains(t) || app.aliases.contains(t))
            {
                return None;
            }
            let rank = if app.search_name == query {
                0
            } else if app.search_name.starts_with(&query) {
                1
            } else if terms.iter().all(|t| app.search_name.contains(t)) {
                2
            } else {
                3
            };
            Some((rank, i))
        })
        .collect();
    result.sort_unstable();
    result.into_iter().map(|(_, i)| i).collect()
}

type Icon = Option<image::RgbaImage>;

enum CatalogEvent {
    Apps(Vec<App>),
    Icon(String, Icon),
}

struct Catalog {
    rx: Receiver<CatalogEvent>,
    icons: SyncSender<String>,
}

impl Catalog {
    fn start() -> Option<Self> {
        let (tx, rx) = mpsc::channel();
        let (icons, tasks) = mpsc::sync_channel::<String>(24);
        std::thread::Builder::new()
            .name("hyprdeck-run-catalog".to_owned())
            .spawn(move || {
                let desktop = env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();
                let desktops: Vec<_> = desktop.split(':').filter(|part| !part.is_empty()).collect();
                if tx
                    .send(CatalogEvent::Apps(discover(
                        &data_roots(),
                        &locale_names(),
                        &desktops,
                    )))
                    .is_err()
                {
                    return;
                }
                for icon in tasks {
                    let image = if Path::new(&icon).is_absolute() {
                        icon_utils::load_icon_from_path(Path::new(&icon))
                    } else {
                        icon_utils::load_notification_icon(&icon)
                    };
                    if tx.send(CatalogEvent::Icon(icon, image)).is_err() {
                        break;
                    }
                }
            })
            .ok()?;
        Some(Self { rx, icons })
    }
}

pub(crate) struct RunDrawer {
    catalog: Option<Catalog>,
    loading: bool,
    apps: Vec<App>,
    icons: RefCell<HashMap<String, Icon>>,
    pending: RefCell<HashSet<String>>,
    query: String,
    found: Vec<usize>,
    selection: usize,
    first: usize,
    pointer: Option<usize>,
    pressed: Option<usize>,
    // Viewport is compositor-fixed. Rendering and input share row geometry.
    visible: Cell<usize>,
}

impl RunDrawer {
    pub(crate) fn new() -> Self {
        let mut drawer = Self::with_apps(Vec::new());
        drawer.catalog = Catalog::start();
        drawer.loading = drawer.catalog.is_some();
        drawer
    }

    fn with_apps(apps: Vec<App>) -> Self {
        let found = query_results(&apps, "");
        Self {
            catalog: None,
            loading: false,
            apps,
            found,
            icons: RefCell::new(HashMap::new()),
            pending: RefCell::new(HashSet::new()),
            query: String::new(),
            selection: 0,
            first: 0,
            pointer: None,
            pressed: None,
            visible: Cell::new(1),
        }
    }

    fn filter(&mut self) {
        self.found = query_results(&self.apps, &self.query);
        self.selection = 0;
        self.first = 0;
        self.pointer = None;
        self.pressed = None;
    }

    fn select(&mut self, index: usize) {
        self.selection = index.min(self.found.len().saturating_sub(1));
        if self.selection < self.first {
            self.first = self.selection;
        }
        let rows = self.visible.get().max(1);
        if self.selection >= self.first + rows {
            self.first = self.selection + 1 - rows;
        }
    }

    fn row(bounds: Rect, row: usize) -> Rect {
        Rect::new(
            bounds.x + MARGIN,
            bounds.y + HEADER + row as f32 * (ROW + GAP),
            (bounds.width - 2. * MARGIN).max(1.),
            ROW,
        )
    }

    fn visible_rows(bounds: Rect) -> usize {
        ((bounds.height - HEADER - MARGIN + GAP) / (ROW + GAP))
            .floor()
            .max(0.) as usize
    }

    fn hit(&self, bounds: Rect, x: f32, y: f32) -> Option<usize> {
        (0..Self::visible_rows(bounds))
            .find(|i| Self::row(bounds, *i).contains(Point::new(x, y)))
            .map(|i| self.first + i)
            .filter(|i| *i < self.found.len())
    }

    fn launch(&self, index: usize) -> PopupEventResult {
        self.found
            .get(index)
            .map_or(PopupEventResult::Ignored, |i| {
                PopupEventResult::Action(self.apps[*i].action())
            })
    }

    fn handle_key(&mut self, key: u32, mods: u32) -> PopupEventResult {
        if key == 0xff1b {
            return PopupEventResult::Close;
        }
        if mods & (keymod::ALT | keymod::LOGO) != 0 {
            return PopupEventResult::Ignored;
        }
        if mods & keymod::CTRL != 0 {
            if matches!(key, 0x75 | 0x55) {
                self.query.clear();
                self.filter();
                return PopupEventResult::Handled;
            }
            return PopupEventResult::Ignored;
        }
        self.pointer = None;
        match key {
            0xff0d | 0xff8d => return self.launch(self.selection),
            0xff52 | 0xff97 => self.select(self.selection.saturating_sub(1)),
            0xff54 | 0xff99 => self.select(self.selection + 1),
            0xff55 => self.select(self.selection.saturating_sub(self.visible.get())),
            0xff56 => self.select(self.selection + self.visible.get()),
            0xff50 => self.select(0),
            0xff57 => self.select(self.found.len().saturating_sub(1)),
            0xff08 => {
                if let Some((i, _)) = self.query.grapheme_indices(true).next_back() {
                    self.query.truncate(i);
                    self.filter();
                }
            }
            _ => {
                let unicode = match key {
                    0x20..=0x7e | 0xa0..=0xff => key,
                    0x01000100..=0x0110ffff => key & 0x00ff_ffff,
                    0xffb0..=0xffb9 => key - 0xffb0 + u32::from('0'),
                    _ => return PopupEventResult::Ignored,
                };
                if let Some(c) = char::from_u32(unicode).filter(|c| !c.is_control())
                    && self.query.chars().count() < 96
                {
                    self.query.push(c);
                    self.filter();
                }
            }
        }
        PopupEventResult::Handled
    }

    fn draw_icon(&self, theme: &ThemeContext, canvas: &mut Pixmap, app: &App, bounds: Rect) {
        if let Some(Some(icon)) = self.icons.borrow().get(&app.icon) {
            draw::draw_image(canvas, icon, bounds, 1.);
            return;
        }
        if !app.icon.is_empty()
            && !self.icons.borrow().contains_key(&app.icon)
            && !self.pending.borrow().contains(&app.icon)
            && let Some(catalog) = &self.catalog
            && catalog.icons.try_send(app.icon.clone()).is_ok()
        {
            self.pending.borrow_mut().insert(app.icon.clone());
        }
        draw::draw_menu_icon(canvas, bounds, theme.colors.drawer.muted);
    }
}

impl PopupContent for RunDrawer {
    fn desired_size(&self, _: &ThemeContext) -> Size {
        Size::new(WIDTH, 652.)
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
        draw::draw_text(
            canvas,
            "Run",
            Rect::new(bounds.x + 16., bounds.y + 8., bounds.width - 32., 32.),
            font,
            22.,
            theme.colors.drawer.foreground,
        );
        let field = Rect::new(
            bounds.x + MARGIN,
            bounds.y + 48.,
            (bounds.width - 2. * MARGIN).max(1.),
            40.,
        );
        draw::fill_rounded_rect(canvas, field, theme.colors.drawer.background, 6.);
        draw::stroke_rounded_rect(canvas, field, theme.colors.drawer.accent, 6., 1.);
        let field_content = field.inset(0., 12., 0., 12.);
        let (input, color) = if self.query.is_empty() {
            ("Search installed apps…", theme.colors.drawer.muted)
        } else {
            (self.query.as_str(), theme.colors.drawer.foreground)
        };
        draw::draw_text_ellipsis(canvas, input, field_content, font, 15., color);
        self.visible.set(Self::visible_rows(bounds));
        let icons_or_no_items = if self.loading {
            "Finding installed apps…"
        } else if self.apps.is_empty() {
            "No installed apps found"
        } else {
            "No matching apps"
        };
        if self.found.is_empty() {
            draw::draw_text(
                canvas,
                icons_or_no_items,
                Rect::new(bounds.x + 18., bounds.y + HEADER, bounds.width - 36., 28.),
                font,
                14.,
                theme.colors.drawer.muted,
            );
        }
        for i in 0..self.visible.get() {
            let visible = self.first + i;
            let Some(index) = self.found.get(visible) else {
                break;
            };
            let app = &self.apps[*index];
            let row = Self::row(bounds, i);
            let selected = self.selection == visible;
            draw::paint_control(
                canvas,
                row,
                theme,
                if selected {
                    draw::ControlRole::Selected
                } else {
                    draw::ControlRole::Secondary
                },
                self.pointer == Some(visible),
                selected && self.pointer.is_none(),
            );
            if self.pressed == Some(visible) && self.pointer == Some(visible) {
                draw::fill_rounded_rect(canvas, row.inset(2., 2., 2., 2.), [0, 0, 0, 36], 4.);
            }
            self.draw_icon(
                theme,
                canvas,
                app,
                Rect::new(row.x + 10., row.y + 11., 32., 32.),
            );
            let x = row.x + 54.;
            let w = (row.width - 64.).max(1.);
            if app.description.is_empty() {
                draw::draw_text_ellipsis(
                    canvas,
                    &app.name,
                    Rect::new(x, row.y, w, ROW),
                    font,
                    15.,
                    theme.colors.drawer.foreground,
                );
            } else {
                draw::draw_text_ellipsis(
                    canvas,
                    &app.name,
                    Rect::new(x, row.y + 6., w, 21.),
                    font,
                    15.,
                    theme.colors.drawer.foreground,
                );
                draw::draw_text_ellipsis(
                    canvas,
                    &app.description,
                    Rect::new(x, row.y + 27., w, 18.),
                    font,
                    12.,
                    theme.colors.drawer.muted,
                );
            }
        }
    }

    fn handle_event(&mut self, event: &InputEvent, bounds: Rect) -> PopupEventResult {
        match *event {
            InputEvent::KeyPress { key, modifiers } => {
                let result = self.handle_key(key, modifiers);
                if !matches!(result, PopupEventResult::Ignored) {
                    self.pointer = None;
                    self.pressed = None;
                }
                result
            }
            InputEvent::MouseMove { x, y } => {
                let prev = self.pointer;
                self.pointer = self.hit(bounds, x, y);
                if self.pointer != prev {
                    PopupEventResult::Handled
                } else {
                    PopupEventResult::Ignored
                }
            }
            InputEvent::MousePress {
                x,
                y,
                button: MouseButton::Left,
            } => {
                self.pressed = self.hit(bounds, x, y);
                PopupEventResult::Handled
            }
            InputEvent::MouseRelease {
                x,
                y,
                button: MouseButton::Left,
            } => {
                let pressed = self.pressed.take();
                if let Some(index) = self.hit(bounds, x, y)
                    && pressed == Some(index)
                {
                    self.launch(index)
                } else {
                    PopupEventResult::Handled
                }
            }
            InputEvent::Scroll { dy, .. } if dy != 0. => {
                let max = self.found.len().saturating_sub(self.visible.get());
                self.first = match dy.is_sign_positive() {
                    true => (self.first + 1).min(max),
                    false => self.first.saturating_sub(1),
                };
                self.selection = self
                    .selection
                    .clamp(
                        self.first,
                        self.first + self.visible.get().saturating_sub(1),
                    )
                    .min(self.found.len().saturating_sub(1));
                self.pointer = None;
                self.pressed = None;
                PopupEventResult::Handled
            }
            _ => PopupEventResult::Ignored,
        }
    }

    fn update(&mut self) -> bool {
        let mut dirty = false;
        while let Some(event) = self.catalog.as_ref().and_then(|c| c.rx.try_recv().ok()) {
            dirty = true;
            match event {
                CatalogEvent::Apps(apps) => {
                    self.loading = false;
                    self.apps = apps;
                    self.filter();
                }
                CatalogEvent::Icon(id, image) => {
                    self.pending.get_mut().remove(&id);
                    self.icons.get_mut().insert(id, image);
                }
            }
        }
        dirty
    }

    fn pointer_left(&mut self) -> bool {
        let redraw = self.pointer.take().is_some();
        self.pressed = None;
        redraw
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixture(PathBuf);
    impl Fixture {
        fn new() -> Self {
            let path = env::temp_dir().join(format!(
                "hyprdeck-run-catalog-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn file(&self, name: &str, content: &str) {
            let file = self.0.join(name);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, content).unwrap();
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn app_catalog_obeys_desktop_id_precedence_visibility_locale_and_try_exec() {
        let fixture = Fixture::new();
        fixture.file("user/a/tool.desktop", "[Desktop Entry]\nHidden=true");
        fixture.file(
            "system/a-tool.desktop",
            "[Desktop Entry]\nType=Application\nName=Should be hidden\nExec=fake",
        );
        fixture.file("user/ghost.desktop","[Desktop Entry]\nType=Application\nName=Ghost\nTryExec=/zz/run-drawer-missing\nExec=fake");
        fixture.file(
            "user/no-display.desktop",
            "[Desktop Entry]\nType=Application\nName=Helper\nNoDisplay=true\nExec=fake",
        );
        fixture.file(
            "user/only.desktop",
            "[Desktop Entry]\nType=Application\nName=Other desktop\nOnlyShowIn=GNOME;\nExec=fake",
        );
        fixture.file(
            "user/not.desktop",
            "[Desktop Entry]\nType=Application\nName=Other desktop\nNotShowIn=Hyprland;\nExec=fake",
        );
        fixture.file("user/view.desktop","[Desktop Entry]\nType=Application\nName=Viewer\nName[fr]=Visionneuse\nKeywords[fr]=images;spectacles;\nIcon=eye\nTryExec=/bin/true\nExec=fake\n[Desktop Action New]\nName=Wrong group");
        fixture.file(
            "system/text.desktop",
            "[Desktop Entry]\nType=Application\nName=Editor\nDBusActivatable=true",
        );
        fixture.file(
            "system/also.desktop",
            "[Desktop Entry]\nType=Link\nName=URL\nURL=https://example.org",
        );
        let entries = discover(
            &[fixture.0.join("user"), fixture.0.join("system")],
            &["fr".into()],
            &["Hyprland"],
        );
        assert_eq!(
            entries
                .iter()
                .map(|app| app.name.as_str())
                .collect::<Vec<_>>(),
            ["Editor", "Visionneuse"]
        );
        assert_eq!(entries[1].icon, "eye");
        assert_eq!(query_results(&entries, "IMAGE vis"), vec![1]);
    }

    fn test_app(name: &str, aliases: &str) -> App {
        App {
            id: name.into(),
            name: name.into(),
            description: String::new(),
            aliases: aliases.into(),
            search_name: name.to_lowercase(),
            icon: String::new(),
            file: format!("/installed apps/{name}.desktop"),
        }
    }

    fn event(drawer: &mut RunDrawer, key: u32) -> PopupEventResult {
        drawer.handle_event(
            &InputEvent::KeyPress { key, modifiers: 0 },
            Rect::new(0., 0., 412., 652.),
        )
    }

    #[test]
    fn searching_then_enter_uses_only_the_selected_desktop_entry() {
        let mut drawer = RunDrawer::with_apps(vec![
            test_app("A Viewer", "firefox browser"),
            test_app("Firefox", "browser"),
            test_app("Krita", "editor"),
        ]);
        for c in "firefox".chars() {
            let _ = event(&mut drawer, u32::from(c));
        }
        assert!(matches!(event(&mut drawer,0xff0d),
            PopupEventResult::Action(Action::Exec{command,args})
            if command == "gio" && args == ["launch", "/installed apps/Firefox.desktop"]));
        let _ = event(&mut drawer, 0xff54);
        assert!(matches!(event(&mut drawer,0xff0d),
            PopupEventResult::Action(Action::Exec{args,..}) if args[1] == "/installed apps/A Viewer.desktop"));
        for c in " && arbitrary-command".chars() {
            let _ = event(&mut drawer, u32::from(c));
        }
        assert!(matches!(
            event(&mut drawer, 0xff0d),
            PopupEventResult::Ignored
        ));
        assert!(matches!(
            event(&mut drawer, 0xff1b),
            PopupEventResult::Close
        ));
    }

    #[test]
    fn click_release_must_match_its_original_visible_row() {
        let mut drawer = RunDrawer::with_apps(vec![test_app("A", ""), test_app("B", "")]);
        let bounds = Rect::new(0., 0., 412., 652.);
        let action = |p: Point, release: bool| {
            if release {
                InputEvent::MouseRelease {
                    x: p.x,
                    y: p.y,
                    button: MouseButton::Left,
                }
            } else {
                InputEvent::MousePress {
                    x: p.x,
                    y: p.y,
                    button: MouseButton::Left,
                }
            }
        };
        let a = RunDrawer::row(bounds, 0).center();
        let b = RunDrawer::row(bounds, 1).center();
        assert!(matches!(
            drawer.handle_event(&action(a, true), bounds),
            PopupEventResult::Handled
        ));
        let _ = drawer.handle_event(&action(a, false), bounds);
        assert!(matches!(
            drawer.handle_event(&action(b, true), bounds),
            PopupEventResult::Handled
        ));
        let _ = drawer.handle_event(&action(b, false), bounds);
        assert!(matches!(
            drawer.handle_event(&action(b, true), bounds),
            PopupEventResult::Action(_)
        ));
    }

    #[test]
    fn keyboard_navigation_keeps_the_selected_result_visible() {
        let apps = (0..40)
            .map(|i| test_app(&format!("App {i:02}"), ""))
            .collect();
        let mut drawer = RunDrawer::with_apps(apps);
        let bound = Rect::new(0., 0., 412., 300.);
        drawer.visible.set(RunDrawer::visible_rows(bound));
        for _ in 0..10 {
            let _ = event(&mut drawer, 0xff54);
        }
        assert_eq!(drawer.selection, 10);
        assert!(drawer.first > 0);
        assert!(
            drawer.first <= drawer.selection
                && drawer.selection < drawer.first + drawer.visible.get()
        );
        let _ = event(&mut drawer, 0xff50);
        assert_eq!((drawer.selection, drawer.first), (0, 0));
    }
}

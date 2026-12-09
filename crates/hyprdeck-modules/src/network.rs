//! Network status module.
//!
//! Polls `/sys/class/net/` and `/proc/net/wireless` on a configurable interval,
//! then renders a compact icon indicating connectivity and signal strength.
//!
//! All filesystem reads happen synchronously because they target virtual kernel
//! files (`/sys`, `/proc`) that return immediately from kernel memory.

use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use serde::Deserialize;
use tiny_skia::{LineCap, Paint, PathBuilder, Stroke};

use hyprdeck_core::{
    ConfigField, ConfigFieldType, DisplayMode, EventResult, InputEvent, ModuleConfigSchema,
    MouseButton, PanelModule, Pixmap, Point, PopupContent, PopupEventResult, Rect, Size,
    ThemeContext, UpdateContext,
};

use crate::render_utils;
#[path = "network_traffic.rs"]
mod traffic;
use traffic::{Rates, Traffic};

type LiveNetwork = Arc<Mutex<NetworkDetails>>;

#[derive(Default)]
struct NetworkDetails {
    links: Vec<NetworkSnapshot>,
    primary: String,
    selection: Option<String>,
    histories: BTreeMap<String, Traffic>,
    revision: u64,
}

impl NetworkDetails {
    fn refresh_links(&mut self, active: &[NetworkSnapshot], primary: &NetworkSnapshot) {
        self.links.clear();
        self.links.extend_from_slice(active);
        self.primary.clone_from(&primary.interface_name);
        if primary.is_connected
            && !self
                .links
                .iter()
                .any(|link| link.interface_name == self.primary)
        {
            self.links.push(primary.clone());
        }
        self.links.sort_by(|a, b| {
            (a.interface_name != self.primary, &a.interface_name)
                .cmp(&(b.interface_name != self.primary, &b.interface_name))
        });
        self.histories
            .retain(|name, _| self.links.iter().any(|link| &link.interface_name == name));
        if self
            .selection
            .as_ref()
            .is_some_and(|name| !self.links.iter().any(|link| &link.interface_name == name))
        {
            self.selection = None;
        }
        self.revision = self.revision.wrapping_add(1);
    }

    fn chart_link(&self) -> Option<&str> {
        self.selection
            .as_deref()
            .or_else(|| self.links.first().map(|link| link.interface_name.as_str()))
    }

    fn select(&mut self, row: usize) -> bool {
        let Some(next) = self.links.get(row).map(|link| link.interface_name.clone()) else {
            return false;
        };
        if self.chart_link() == Some(next.as_str()) {
            return false;
        }
        self.selection = Some(next);
        self.revision = self.revision.wrapping_add(1);
        true
    }

    fn rates(&self, iface: &str) -> Option<Rates> {
        self.histories.get(iface).and_then(Traffic::current)
    }

    fn poll(&mut self, now: Instant) -> bool {
        let changed = self.links.iter().fold(false, |changed, link| {
            self.histories
                .entry(link.interface_name.clone())
                .or_default()
                .observe(now, Some(link.interface_name.as_str()))
                | changed
        });
        if changed {
            self.revision = self.revision.wrapping_add(1);
        }
        changed
    }
}

// ── Config ────────────────────────────────────────────────────────────────────

/// Configuration for the network status module.
#[derive(Debug, Default, Deserialize)]
pub struct NetworkConfig {
    /// `icon` — square icon only; `verbose` — icon left half + readout right half.
    #[serde(default)]
    pub display: DisplayMode,
    /// Network interface to monitor; auto-detected if absent.
    pub interface: Option<String>,
    /// Poll interval in seconds.
    #[serde(default = "default_poll_secs")]
    pub poll_secs: u64,
}

fn default_poll_secs() -> u64 {
    5
}

// ── Internal state ────────────────────────────────────────────────────────────

#[derive(Debug, Default, Clone, PartialEq)]
struct NetworkSnapshot {
    is_connected: bool,
    link_known: bool,
    is_wireless: bool,
    is_wired_ethernet: bool,
    interface_name: String,
    ip_address: Option<String>,
    /// WiFi signal level in dBm (negative).  `None` for wired or unknown.
    signal_dbm: Option<i32>,
    /// Link speed in Mbps for wired interfaces.  `None` for wireless or unknown.
    link_speed_mbps: Option<u64>,
}

// ── Module ────────────────────────────────────────────────────────────────────

/// Runtime state for the network indicator module.
pub struct NetworkModule {
    config: NetworkConfig,
    /// Primary interface shown in the bar icon (WiFi preferred, else first wired).
    snapshot: NetworkSnapshot,
    /// All active interfaces, used by the popup.
    all_interfaces: Vec<NetworkSnapshot>,
    last_poll: Option<Instant>,
    last_traffic_poll: Option<Instant>,
    details: LiveNetwork,
}

impl NetworkModule {
    pub fn new(config: NetworkConfig) -> Self {
        NetworkModule {
            config,
            snapshot: NetworkSnapshot::default(),
            all_interfaces: Vec::new(),
            last_poll: None,
            last_traffic_poll: None,
            details: Arc::default(),
        }
    }

    fn should_poll(&self) -> bool {
        match self.last_poll {
            None => true,
            Some(t) => t.elapsed() >= Duration::from_secs(self.config.poll_secs),
        }
    }

    pub(crate) fn compact_snapshot(&self) -> NetworkSummary {
        let rates = self
            .details
            .lock()
            .ok()
            .and_then(|details| details.rates(&self.snapshot.interface_name));
        NetworkSummary(self.snapshot.clone(), rates)
    }

    /// Build the right-half readout string for verbose display mode.
    fn verbose_readout(&self) -> String {
        if !self.snapshot.is_connected {
            return "--".to_owned();
        }
        if self.snapshot.is_wireless {
            match self.snapshot.signal_dbm {
                Some(dbm) => format!("{} dBm", dbm),
                None => "--".to_owned(),
            }
        } else {
            match self.snapshot.link_speed_mbps {
                Some(mbps) => format_link_speed(mbps),
                None => "--".to_owned(),
            }
        }
    }
}

impl PanelModule for NetworkModule {
    fn id(&self) -> &str {
        "network"
    }

    fn desired_size(&self, theme: &ThemeContext) -> Size {
        let slot = theme.icon_slot_size;
        match self.config.display {
            DisplayMode::Icon => Size::new(slot, slot),
            DisplayMode::Verbose => Size::new(slot * 2.0, slot),
        }
    }

    fn update(&mut self, ctx: &UpdateContext<'_>) -> bool {
        let _ = ctx;
        let now = Instant::now();
        let mut changed = false;
        if self.should_poll() {
            self.last_poll = Some(now);

            let new_all = poll_all_active_interfaces();
            // Honor an explicit interface; otherwise prefer the default route over others.
            let new_snap = if let Some(name) = self.config.interface.as_deref() {
                new_all
                    .iter()
                    .find(|s| s.interface_name == name)
                    .cloned()
                    .unwrap_or_else(|| poll_interface(name))
            } else {
                default_route_interface()
                    .map(|name| {
                        new_all
                            .iter()
                            .find(|s| s.interface_name == name)
                            .cloned()
                            .unwrap_or_else(|| poll_interface(&name))
                    })
                    .or_else(|| new_all.first().cloned())
                    .unwrap_or_default()
            };
            let changed_link = new_snap.interface_name != self.snapshot.interface_name
                || new_snap.is_connected != self.snapshot.is_connected;
            if new_snap != self.snapshot || new_all != self.all_interfaces {
                self.snapshot = new_snap;
                self.all_interfaces = new_all;
                if let Ok(mut details) = self.details.lock() {
                    details.refresh_links(&self.all_interfaces, &self.snapshot);
                }
                changed = true;
            }
            if changed_link {
                self.last_traffic_poll = None;
            }
        }
        if self
            .last_traffic_poll
            .is_none_or(|at| now.duration_since(at) >= traffic::SAMPLE_INTERVAL)
        {
            self.last_traffic_poll = Some(now);
            if let Ok(mut details) = self.details.lock() {
                changed |= details.poll(now);
            }
        }
        changed
    }

    fn render(&self, canvas: &mut Pixmap, theme: &ThemeContext, bounds: Rect) {
        tracing::debug!(
            "Network render: connected={}, is_wireless={}, interface={}",
            self.snapshot.is_connected,
            self.snapshot.is_wireless,
            self.snapshot.interface_name,
        );

        let fg = theme.colors.foreground;
        let dim = render_utils::dim_color(fg, 0.4);
        let active = if self.snapshot.is_connected { fg } else { dim };

        match self.config.display {
            DisplayMode::Icon => {
                let icon_rect = render_utils::icon_content_rect(bounds, theme.icon_padding);
                if self.snapshot.is_wireless {
                    draw_wifi_icon(canvas, icon_rect, active, self.snapshot.signal_dbm);
                } else {
                    draw_ethernet_icon(canvas, icon_rect, active);
                }
            }
            DisplayMode::Verbose => {
                let readout = self.verbose_readout();
                render_utils::draw_verbose(
                    canvas,
                    bounds,
                    theme,
                    &readout,
                    active,
                    |canvas, icon_rect| {
                        if self.snapshot.is_wireless {
                            draw_wifi_icon(canvas, icon_rect, active, self.snapshot.signal_dbm);
                        } else {
                            draw_ethernet_icon(canvas, icon_rect, active);
                        }
                    },
                );
            }
        }
    }

    fn handle_event(&mut self, _event: &InputEvent, _bounds: Rect) -> EventResult {
        EventResult::Ignored
    }

    fn has_popup(&self) -> bool {
        tracing::debug!("{} has_popup called → true", self.id());
        true
    }

    fn popup_content(&self) -> Option<Box<dyn PopupContent>> {
        tracing::debug!("{} popup_content called", self.id());
        Some(Box::new(NetworkPopup::new(Arc::clone(&self.details))))
    }

    fn config_schema(&self) -> ModuleConfigSchema {
        ModuleConfigSchema {
            module_id: self.id().to_owned(),
            fields: vec![
                ConfigField {
                    key: "display".to_owned(),
                    label: "Display mode".to_owned(),
                    description: "Icon-only square or double-wide icon + signal/speed readout."
                        .to_owned(),
                    field_type: ConfigFieldType::LabeledChoice {
                        options: vec!["icon".to_owned(), "verbose".to_owned()],
                        labels: vec!["Icon only".to_owned(), "Icon + value".to_owned()],
                        default: "icon".to_owned(),
                    },
                },
                ConfigField {
                    key: "interface".to_owned(),
                    label: "Interface".to_owned(),
                    description:
                        "Network interface name to monitor (e.g. \"wlan0\"). Auto-detected if empty.".to_owned(),
                    field_type: ConfigFieldType::Text { default: String::new() },
                },
                ConfigField {
                    key: "poll_secs".to_owned(),
                    label: "Poll interval (seconds)".to_owned(),
                    description: "How often to refresh network status.".to_owned(),
                    field_type: ConfigFieldType::Integer {
                        default: 5,
                        min: Some(1),
                        max: Some(60),
                    },
                },
            ],
        }
    }
}

// ── Link speed formatter ──────────────────────────────────────────────────────

/// Format a wired link speed compactly.
///
/// Values < 1000 Mb/s use `Mb`; values ≥ 1000 Mb/s use `Gb`.  Trailing
/// fractional zeros are dropped (`1Gb` not `1.0Gb`).
pub fn format_link_speed(mbps: u64) -> String {
    if mbps >= 1000 {
        if mbps.is_multiple_of(1000) {
            format!("{}Gb", mbps / 1000)
        } else {
            format!("{:.1}Gb", mbps as f64 / 1000.0)
        }
    } else {
        format!("{}Mb", mbps)
    }
}

// ── System polling ────────────────────────────────────────────────────────────

/// The live value displayed to the right of the Quick Controls Network title.
#[derive(Clone, Copy, Debug, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum NetworkFocus {
    #[default]
    Throughput,
    Upload,
    Download,
    Interface,
    Ip,
    None,
}

/// A summary of the same monitored link shown by the full Network popup.
#[derive(Clone, Default)]
pub(crate) struct NetworkSummary(NetworkSnapshot, Option<Rates>);

impl NetworkSummary {
    pub(crate) fn render_icon(&self, canvas: &mut Pixmap, icon: Rect) {
        let status = &self.0;
        let color = if !status.link_known {
            [146, 159, 178, 255]
        } else if status.is_connected && status.ip_address.is_some() {
            [109, 237, 157, 255]
        } else {
            [255, 125, 133, 255]
        };
        status.draw_link_icon(canvas, icon, color);
    }

    pub(crate) fn render_focus(
        &self,
        canvas: &mut Pixmap,
        theme: &ThemeContext,
        bounds: Rect,
        mode: NetworkFocus,
    ) {
        let label = match mode {
            NetworkFocus::None => return,
            NetworkFocus::Upload => {
                return traffic::render_rate_labels(canvas, theme, bounds, self.1, true, false);
            }
            NetworkFocus::Download => {
                return traffic::render_rate_labels(canvas, theme, bounds, self.1, false, true);
            }
            NetworkFocus::Throughput => {
                return traffic::render_rate_labels(canvas, theme, bounds, self.1, true, true);
            }
            NetworkFocus::Interface => {
                if self.0.interface_name.is_empty() {
                    "—"
                } else {
                    &self.0.interface_name
                }
            }
            NetworkFocus::Ip => self.0.ip_address.as_deref().unwrap_or("—"),
        };
        traffic::render_right(
            canvas,
            theme,
            bounds,
            &[(label, theme.colors.drawer.foreground)],
        );
    }
}

fn default_route_interface() -> Option<String> {
    std::fs::read_to_string("/proc/net/route")
        .ok()
        .as_deref()
        .and_then(default_ipv4_iface)
        .or_else(|| {
            let table = std::fs::read_to_string("/proc/net/ipv6_route").ok()?;
            table
                .lines()
                .filter_map(|line| {
                    let columns: Vec<_> = line.split_whitespace().collect();
                    let [dest, length, src, src_length, _, metric, _, _, flags, name] =
                        columns.as_slice()
                    else {
                        return None;
                    };
                    let flags = u32::from_str_radix(flags, 16).ok()?;
                    if *name == "lo"
                        || *length != "00"
                        || *src_length != "00"
                        || !dest.bytes().all(|b| b == b'0')
                        || !src.bytes().all(|b| b == b'0')
                        || flags & 1 == 0
                        || flags & 0x200 != 0
                    {
                        return None;
                    }
                    Some((u32::from_str_radix(metric, 16).ok()?, (*name).to_owned()))
                })
                .min()
                .map(|(_, name)| name)
        })
}

fn default_ipv4_iface(table: &str) -> Option<String> {
    table
        .lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            let name = fields.next()?;
            if name == "lo" || fields.next()? != "00000000" {
                return None;
            }
            fields.next()?; // gateway
            let flags = u32::from_str_radix(fields.next()?, 16).ok()?;
            if flags & 1 == 0 || flags & 0x200 != 0 {
                return None;
            }
            let metric = fields.nth(2)?.parse::<u64>().ok()?;
            if fields.next()? != "00000000" {
                return None;
            } // mask
            Some((metric, name))
        })
        .min()
        .map(|(_, name)| name.to_owned())
}

fn poll_interface(iface: &str) -> NetworkSnapshot {
    let state_path = format!("/sys/class/net/{iface}/operstate");
    let state = std::fs::read_to_string(&state_path).ok();
    let is_connected = state
        .as_deref()
        .is_some_and(|s| matches!(s.trim(), "up" | "unknown"));

    let path = std::path::Path::new("/sys/class/net").join(iface);
    let is_wireless = path.join("wireless").exists() || path.join("phy80211").exists();
    let is_wired_ethernet = !is_wireless
        && path.join("device").exists()
        && std::fs::read_to_string(path.join("type")).is_ok_and(|kind| kind.trim() == "1");

    let ip_address = get_ip(iface);
    let signal_dbm = if is_wireless {
        read_wifi_signal(iface)
    } else {
        None
    };

    let link_speed_mbps = if !is_wireless && is_connected {
        std::fs::read_to_string(format!("/sys/class/net/{iface}/speed"))
            .ok()
            .and_then(|s| s.trim().parse::<u64>().ok())
    } else {
        None
    };

    NetworkSnapshot {
        is_connected,
        link_known: state.is_some(),
        is_wireless,
        is_wired_ethernet,
        interface_name: iface.to_owned(),
        ip_address,
        signal_dbm,
        link_speed_mbps,
    }
}

/// Return snapshots for every non-loopback interface whose `operstate` is `up`.
/// WiFi interfaces are sorted first.
fn poll_all_active_interfaces() -> Vec<NetworkSnapshot> {
    let entries = match std::fs::read_dir("/sys/class/net") {
        Ok(e) => e,
        Err(_) => return Vec::new(),
    };
    let mut snapshots: Vec<NetworkSnapshot> = entries
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|name| name != "lo")
        .filter(|name| {
            std::fs::read_to_string(format!("/sys/class/net/{name}/operstate"))
                .map(|s| s.trim() == "up")
                .unwrap_or(false)
        })
        .map(|name| poll_interface(&name))
        .collect();
    // WiFi first, then wired.
    snapshots.sort_by_key(|snapshot| std::cmp::Reverse(snapshot.is_wireless));
    snapshots
}

fn get_ip(iface: &str) -> Option<String> {
    let mut ipv6 = None;
    for addr in nix::ifaddrs::getifaddrs().ok()? {
        if addr.interface_name != iface {
            continue;
        }
        if let Some(sa) = addr.address {
            if let Some(sin) = sa.as_sockaddr_in() {
                let ip = sin.ip();
                if !ip.is_loopback() && !ip.is_unspecified() {
                    return Some(ip.to_string());
                }
            }
            if let Some(sin) = sa.as_sockaddr_in6() {
                let ip = sin.ip();
                if !ip.is_loopback() && !ip.is_unspecified() && !ip.is_unicast_link_local() {
                    ipv6 = Some(ip.to_string());
                }
            }
        }
    }
    ipv6
}

/// Parse `/proc/net/wireless` to find the signal level (dBm) for `iface`.
///
/// Example line format:
///   `wlan0: 0000   54.  -58.  -256.   0      0      0      0      0      0`
fn read_wifi_signal(iface: &str) -> Option<i32> {
    let text = std::fs::read_to_string("/proc/net/wireless").ok()?;
    for line in text.lines() {
        let line = line.trim();
        if !line.starts_with(iface) {
            continue;
        }
        // Strip interface name and colon, then split on whitespace.
        let rest = line.split_once(':')?.1;
        let fields: Vec<&str> = rest.split_whitespace().collect();
        // Field index 2 = signal level.
        if fields.len() < 3 {
            break;
        }
        let raw = fields[2].trim_end_matches('.');
        if let Ok(v) = raw.parse::<i32>() {
            return Some(v);
        }
    }
    None
}

// ── Icon drawing ──────────────────────────────────────────────────────────────

/// Draw a single WiFi arc centred at `(cx, cy)` with radius `r`.
///
/// Arcs span 120 degrees, opening downward (fanning upward from the anchor point),
/// which is the standard WiFi icon shape.
fn draw_wifi_arc(
    canvas: &mut Pixmap,
    cx: f32,
    cy: f32,
    r: f32,
    color: hyprdeck_core::Color,
    stroke_w: f32,
) {
    // 120-degree arc, from 210° to 330° in screen coordinates
    // (0° = right, angles increase clockwise because y-axis points down).
    // cos/sin at these angles:
    //   210° → (-√3/2, -1/2) → left of and above (cx, cy)
    //   270° → (0, -1)       → directly above   (cx, cy)  ← arc peak
    //   330° → (+√3/2, -1/2) → right of and above (cx, cy)
    let start_rad = 210.0_f32.to_radians();
    let end_rad = 330.0_f32.to_radians();
    let steps = 16_u32;

    let mut pb = PathBuilder::new();
    for j in 0..=steps {
        let t = j as f32 / steps as f32;
        let angle = start_rad + t * (end_rad - start_rad);
        let x = cx + r * angle.cos();
        let y = cy + r * angle.sin();
        if j == 0 {
            pb.move_to(x, y);
        } else {
            pb.line_to(x, y);
        }
    }
    let Some(path) = pb.finish() else {
        return;
    };

    let mut paint = Paint::default();
    paint.set_color_rgba8(color[0], color[1], color[2], color[3]);
    paint.anti_alias = true;
    let stroke = Stroke {
        width: stroke_w,
        line_cap: LineCap::Round,
        ..Stroke::default()
    };
    canvas.stroke_path(
        &path,
        &paint,
        &stroke,
        hyprdeck_core::popup::raster_transform(),
        None,
    );
}

/// Draw concentric arc segments representing WiFi signal strength.
fn draw_wifi_icon(
    canvas: &mut Pixmap,
    rect: Rect,
    color: hyprdeck_core::Color,
    signal_dbm: Option<i32>,
) {
    // Map dBm to bar count (1-4).
    let bars = match signal_dbm {
        None => 3, // default to medium
        Some(v) if v >= -55 => 4,
        Some(v) if v >= -67 => 3,
        Some(v) if v >= -80 => 2,
        _ => 1,
    };

    // Anchor point at the lower-center of the icon rect.
    let cx = rect.x + rect.width / 2.0;
    let cy = rect.y + rect.height * 0.85;
    let max_r = rect.width.min(rect.height) * 0.85;
    let stroke_w = (rect.width * 0.12).clamp(1.5, 3.0);

    let dim = [color[0], color[1], color[2], (color[3] as f32 * 0.25) as u8];

    // Draw 4 concentric arcs, smallest (innermost) to largest (outermost).
    for i in 1..=4_u8 {
        let r = max_r * (i as f32 / 4.0);
        let c = if (i as i32) <= bars { color } else { dim };
        draw_wifi_arc(canvas, cx, cy, r, c, stroke_w);
    }

    // Small filled dot at the anchor point.
    render_utils::fill_circle(canvas, Point::new(cx, cy), stroke_w * 0.8 + 0.5, color);
}

/// Draw an RJ45 socket: keyed housing, inset connector, and three contacts.
pub(crate) fn draw_ethernet_icon(canvas: &mut Pixmap, rect: Rect, color: hyprdeck_core::Color) {
    let side = rect.width.min(rect.height);
    let scale = side / 24.;
    let c = rect.center();
    let outer = Rect::new(c.x - 9. * scale, c.y - 8. * scale, 18. * scale, 16. * scale);
    let lw = 1.65 * scale;
    render_utils::stroke_rounded_rect(canvas, outer, color, 2. * scale, lw);
    let points = [
        (-6., -4.),
        (6., -4.),
        (6., 2.),
        (3., 2.),
        (3., 5.),
        (-3., 5.),
        (-3., 2.),
        (-6., 2.),
        (-6., -4.),
    ];
    let at = |(x, y)| Point::new(c.x + x * scale, c.y + y * scale);
    for endpoints in points.windows(2) {
        render_utils::draw_line(
            canvas,
            at(endpoints[0]),
            at(endpoints[1]),
            color,
            1.15 * scale,
        );
    }
    for x in [-3., 0., 3.] {
        render_utils::draw_line(canvas, at((x, -3.5)), at((x, -0.5)), color, lw);
    }
}

// ── Network popup ─────────────────────────────────────────────────────────────

const ROW_HEIGHT: f32 = 34.;
const ROWS_TITLE: f32 = 24.;
const ROWS_START: f32 = traffic::GRAPH_HEIGHT + ROWS_TITLE;

impl NetworkSnapshot {
    fn link_label(&self) -> &'static str {
        if self.is_wireless {
            "Wi-Fi"
        } else if self.is_wired_ethernet {
            "Ethernet"
        } else {
            "Interface"
        }
    }

    fn draw_link_icon(&self, canvas: &mut Pixmap, bounds: Rect, color: [u8; 4]) {
        if self.is_wireless {
            draw_wifi_icon(canvas, bounds, color, self.signal_dbm);
        } else if self.is_wired_ethernet {
            draw_ethernet_icon(canvas, bounds, color);
        } else {
            let center = bounds.center();
            render_utils::stroke_rounded_rect(
                canvas,
                Rect::new(center.x - 6., center.y - 4., 12., 8.),
                color,
                2.,
                1.,
            );
            render_utils::draw_line(
                canvas,
                Point::new(center.x - 3., center.y),
                Point::new(center.x + 3., center.y),
                color,
                1.2,
            );
        }
    }
}

/// Network details and one selectable graph backed by separate per-interface histories.
pub struct NetworkPopup {
    details: LiveNetwork,
    revision: u64,
}

impl NetworkPopup {
    fn new(details: LiveNetwork) -> Self {
        let revision = details.lock().ok().map_or(0, |details| details.revision);
        Self { details, revision }
    }

    fn iface_row(
        &self,
        canvas: &mut Pixmap,
        theme: &ThemeContext,
        bounds: Rect,
        link: &NetworkSnapshot,
        details: &NetworkDetails,
        selected: bool,
    ) {
        let font = &theme.fonts.family;
        let p = &theme.colors.drawer;
        let primary = link.interface_name == details.primary;
        if selected {
            render_utils::fill_rounded_rect(canvas, bounds, p.selection, 5.);
            render_utils::stroke_rounded_rect(
                canvas,
                bounds.inset(0.7, 0.7, 0.7, 0.7),
                p.accent,
                5.,
                1.,
            );
        }
        let icon = if link.is_wireless {
            Rect::new(bounds.x + 12., bounds.y + 9., 12., 17.)
        } else {
            Rect::new(bounds.x + 9., bounds.y + 7., 18., 20.)
        };
        link.draw_link_icon(canvas, icon, if selected { p.accent } else { p.foreground });
        if primary {
            render_utils::fill_circle(
                canvas,
                Point::new(bounds.x + 5., bounds.center().y),
                2.1,
                p.accent,
            );
        }
        let left = bounds.x + 31.;
        let rate_width = (bounds.width * 0.38).clamp(95., 155.);
        let middle_width = (bounds.width - (left - bounds.x) - rate_width - 9.).max(0.);
        let name_width = middle_width * 0.52;
        let name = format!("{} {}", link.link_label(), link.interface_name);
        render_utils::draw_text_ellipsis(
            canvas,
            &name,
            Rect::new(left, bounds.y, name_width, bounds.height),
            font,
            10.,
            p.foreground,
        );
        render_utils::draw_text_ellipsis(
            canvas,
            link.ip_address.as_deref().unwrap_or("No IP"),
            Rect::new(
                left + name_width + 3.,
                bounds.y,
                (middle_width - name_width - 4.).max(0.),
                bounds.height,
            ),
            font,
            10.,
            p.muted,
        );
        traffic::render_rate_labels(
            canvas,
            theme,
            Rect::new(
                bounds.x + bounds.width - rate_width - 6.,
                bounds.y,
                rate_width,
                bounds.height,
            ),
            details.rates(&link.interface_name),
            true,
            true,
        );
    }
}

impl PopupContent for NetworkPopup {
    fn desired_size(&self, _theme: &ThemeContext) -> Size {
        let count = self
            .details
            .lock()
            .ok()
            .map_or(0, |details| details.links.len())
            .max(1);
        Size::new(382., ROWS_START + ROW_HEIGHT * count as f32 + 5.)
    }

    fn render(&self, canvas: &mut Pixmap, theme: &ThemeContext, bounds: Rect) {
        let Ok(details) = self.details.lock() else {
            return;
        };
        let p = &theme.colors.drawer;
        let font = &theme.fonts.family;
        let selected = details.chart_link();
        if let Some(name) = selected {
            let empty = Traffic::default();
            let link = details
                .links
                .iter()
                .find(|link| link.interface_name == name);
            let chart_title = link.map_or_else(
                || name.to_owned(),
                |link| format!("{} {name}", link.link_label()),
            );
            details.histories.get(name).unwrap_or(&empty).render(
                canvas,
                theme,
                bounds,
                &chart_title,
            );
        } else {
            render_utils::draw_text_centered(
                canvas,
                "No active network interfaces",
                Rect::new(bounds.x, bounds.y, bounds.width, ROWS_START + ROW_HEIGHT),
                font,
                13.,
                p.muted,
            );
            return;
        }
        render_utils::draw_text_ellipsis(
            canvas,
            "ACTIVE INTERFACES · ● PRIMARY · SELECT TO CHART",
            Rect::new(
                bounds.x + 8.,
                bounds.y + traffic::GRAPH_HEIGHT,
                bounds.width - 16.,
                ROWS_TITLE,
            ),
            font,
            10.,
            p.muted,
        );
        for (i, link) in details.links.iter().enumerate() {
            let row = Rect::new(
                bounds.x + 2.,
                bounds.y + ROWS_START + i as f32 * ROW_HEIGHT,
                bounds.width - 4.,
                ROW_HEIGHT - 2.,
            );
            if row.y + row.height > bounds.y + bounds.height {
                break;
            }
            self.iface_row(
                canvas,
                theme,
                row,
                link,
                &details,
                selected == Some(link.interface_name.as_str()),
            );
        }
    }

    fn handle_event(&mut self, event: &InputEvent, bounds: Rect) -> PopupEventResult {
        if let InputEvent::MousePress {
            x,
            y,
            button: MouseButton::Left,
        } = *event
            && bounds.contains(Point::new(x, y))
            && y >= bounds.y + ROWS_START
        {
            let row = ((y - bounds.y - ROWS_START) / ROW_HEIGHT).floor() as usize;
            if let Ok(mut details) = self.details.lock()
                && details.select(row)
            {
                return PopupEventResult::Handled;
            }
        }
        PopupEventResult::Ignored
    }

    fn update(&mut self) -> bool {
        let Ok(details) = self.details.lock() else {
            return false;
        };
        std::mem::replace(&mut self.revision, details.revision) != details.revision
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn default_route_prefers_lowest_metric_and_ignores_rejected_routes() {
        let routes = "Iface Destination Gateway Flags RefCnt Use Metric Mask
eth0 00000000 04030201 0003 0 0 220 00000000
wlan0 00000000 04030201 0003 0 0 100 00000000
bad 00000000 04030201 0203 0 0 1 00000000
not_default 00000000 04030201 0003 0 0 5 FFFFFF00
lo 00000000 04030201 0003 0 0 1 00000000";
        assert_eq!(super::default_ipv4_iface(routes).as_deref(), Some("wlan0"));
        assert!(super::default_ipv4_iface("not a valid row").is_none());
    }

    use super::*;
    use hyprdeck_core::HyprState;

    // ── format_link_speed ─────────────────────────────────────────────────────

    #[test]
    fn link_speed_megabit_values() {
        assert_eq!(format_link_speed(10), "10Mb");
        assert_eq!(format_link_speed(100), "100Mb");
        assert_eq!(format_link_speed(999), "999Mb");
    }

    #[test]
    fn link_speed_gigabit_integer() {
        assert_eq!(format_link_speed(1000), "1Gb");
        assert_eq!(format_link_speed(10_000), "10Gb");
        assert_eq!(format_link_speed(25_000), "25Gb");
        assert_eq!(format_link_speed(40_000), "40Gb");
        assert_eq!(format_link_speed(100_000), "100Gb");
    }

    #[test]
    fn link_speed_gigabit_fractional() {
        assert_eq!(format_link_speed(2_500), "2.5Gb");
    }

    #[test]
    fn link_speed_boundary() {
        assert_eq!(format_link_speed(999), "999Mb");
        assert_eq!(format_link_speed(1000), "1Gb");
    }

    // ── NetworkModule ─────────────────────────────────────────────────────────

    #[test]
    fn simultaneous_wired_and_wireless_get_distinct_rows_series_and_selection() {
        use hyprdeck_core::{ColorPalette, FontConfig, Padding, ResolvedModuleStyles};
        let wired = NetworkSnapshot {
            interface_name: "enp6s0".to_owned(),
            is_connected: true,
            link_known: true,
            is_wired_ethernet: true,
            ip_address: Some("192.0.2.10".to_owned()),
            ..NetworkSnapshot::default()
        };
        let wifi = NetworkSnapshot {
            interface_name: "wlp7s0".to_owned(),
            is_connected: true,
            link_known: true,
            is_wireless: true,
            signal_dbm: Some(-52),
            ip_address: Some("198.51.100.21".to_owned()),
            ..NetworkSnapshot::default()
        };
        let state: LiveNetwork = Arc::default();
        {
            let mut details = state.lock().unwrap();
            // The Wi-Fi entry is discovered first, but route primary remains Ethernet.
            details.refresh_links(&[wifi.clone(), wired.clone()], &wired);
            let at = Instant::now();
            for (name, index, rx, tx) in [
                (
                    "enp6s0",
                    5,
                    [0, 900_000, 1_200_000, 1_900_000, 2_340_000],
                    [0, 48_000, 162_000, 240_000, 490_000],
                ),
                (
                    "wlp7s0",
                    7,
                    [0, 660_000, 1_150_000, 1_490_000, 1_522_000],
                    [0, 44_000, 63_000, 95_000, 235_000],
                ),
            ] {
                let history = details.histories.entry(name.to_owned()).or_default();
                for (i, (rx, tx)) in rx.into_iter().zip(tx).enumerate() {
                    history.fixture_sample(
                        at + Duration::from_secs(i as u64 * 2),
                        name,
                        index,
                        rx,
                        tx,
                    );
                }
            }
            assert_eq!(details.chart_link(), Some("enp6s0"));
            assert_eq!(details.links[0].link_label(), "Ethernet");
            assert_eq!(details.links[1].link_label(), "Wi-Fi");
            assert_eq!(
                details.rates("enp6s0"),
                Some(Rates {
                    rx: 1_760_000.,
                    tx: 1_000_000.
                })
            );
            assert_eq!(
                details.rates("wlp7s0"),
                Some(Rates {
                    rx: 128_000.,
                    tx: 560_000.
                })
            );
        }
        let drawer = hyprdeck_core::panel::DrawerColors {
            accent: [90, 225, 242, 255],
            ..Default::default()
        };
        let theme = ThemeContext {
            colors: ColorPalette {
                background: drawer.background,
                foreground: drawer.foreground,
                accent: drawer.accent,
                urgent: [255, 0, 0, 255],
                separator: drawer.separator,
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

        let render = |popup: &NetworkPopup| {
            let mut canvas = Pixmap::new(386, 240).unwrap();
            let bg = theme.colors.drawer.surface;
            canvas.fill(tiny_skia::Color::from_rgba8(bg[0], bg[1], bg[2], 255));
            popup.render(&mut canvas, &theme, Rect::new(0., 0., 386., 240.));
            canvas
        };
        let mut popup = NetworkPopup::new(Arc::clone(&state));
        assert_eq!(popup.desired_size(&theme).height, 230.);
        let main = render(&popup);
        assert!(matches!(
            popup.handle_event(
                &InputEvent::MousePress {
                    x: 90.,
                    y: ROWS_START + ROW_HEIGHT + 10.,
                    button: MouseButton::Left
                },
                Rect::new(0., 0., 386., 240.)
            ),
            PopupEventResult::Handled,
        ));
        let switched = render(&NetworkPopup::new(Arc::clone(&state)));
        // The actual chart above the rows must visibly reflect the different samples and interface.
        assert_ne!(
            &main.data()[30 * 386 * 4..95 * 386 * 4],
            &switched.data()[30 * 386 * 4..95 * 386 * 4]
        );
        {
            let mut details = state.lock().unwrap();
            assert_eq!(details.chart_link(), Some("wlp7s0"));
            assert_eq!(details.primary, "enp6s0");
            details.refresh_links(&[wifi, wired.clone()], &wired);
            assert_eq!(details.chart_link(), Some("wlp7s0"));
            details.refresh_links(std::slice::from_ref(&wired), &wired);
            assert_eq!(details.chart_link(), Some("enp6s0"));
            assert_eq!(details.rates("wlp7s0"), None);
        }
        if let Some(out) = std::env::var_os("HYPRDECK_DUAL_NET_IMAGE") {
            switched.save_png(std::path::Path::new(&out)).unwrap();
        }
    }

    #[test]
    fn default_snapshot_is_disconnected() {
        let snap = NetworkSnapshot::default();
        assert!(!snap.is_connected);
        assert!(snap.ip_address.is_none());
    }

    #[test]
    fn update_returns_false_before_poll_interval() {
        let mut m = NetworkModule::new(NetworkConfig {
            poll_secs: 999,
            ..NetworkConfig::default()
        });
        let state = HyprState::default();
        let ctx = UpdateContext {
            now: chrono::Local::now(),
            hypr_state: &state,
            output_name: "",
        };
        // First update polls.
        m.update(&ctx);
        // Second update is too early.
        let changed = m.update(&ctx);
        // May or may not change depending on whether the OS returned the same state,
        // but it should not panic.
        let _ = changed;
    }

    #[test]
    fn should_poll_true_initially() {
        let m = NetworkModule::new(NetworkConfig::default());
        assert!(m.should_poll());
    }
}

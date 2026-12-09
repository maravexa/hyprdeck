use hyprdeck_core::popup::SidebarSide;
use std::collections::{HashMap, HashSet};
use std::os::fd::AsFd;
use std::time::{Duration, Instant};

use clap::Parser;
use smithay_client_toolkit::{
    compositor::{CompositorHandler, CompositorState, Region},
    delegate_compositor, delegate_keyboard, delegate_layer, delegate_output, delegate_pointer,
    delegate_registry, delegate_seat, delegate_shm,
    output::{OutputHandler, OutputState as SctkOutputState},
    registry::{ProvidesRegistryState, RegistryState},
    registry_handlers,
    seat::keyboard::{KeyEvent, KeyboardHandler, Keysym, Modifiers, RawModifiers},
    seat::pointer::{
        BTN_LEFT, BTN_MIDDLE, BTN_RIGHT, PointerEvent, PointerEventKind, PointerHandler,
    },
    seat::{Capability, SeatHandler, SeatState},
    shell::{
        WaylandSurface,
        wlr_layer::{
            Anchor, KeyboardInteractivity, Layer, LayerShell, LayerShellHandler, LayerSurface,
            LayerSurfaceConfigure,
        },
    },
    shm::{Shm, ShmHandler, slot::SlotPool},
};
use tracing::{debug, error, info, trace, warn};
use wayland_client::{
    Connection, EventQueue, Proxy, QueueHandle,
    globals::registry_queue_init,
    protocol::{wl_keyboard, wl_output, wl_pointer, wl_seat, wl_shm, wl_surface},
};

mod borrowed_fd;
mod drawer_dismissal;
mod handoff_overlay;
mod handoff_protocol;
mod handoff_session;
mod instance;
mod notification_store;
mod notifications;

use hyprdeck_core::ipc::HyprIpc;
use hyprdeck_core::{
    App, Edge, InputEvent, InputResult, MouseButton, NOTIFICATION_HEIGHT, Notification,
    NotificationCenter, Point, PopupEventResult, Rect, dispatch_action, keymod,
    notification_placement,
};
use hyprdeck_modules::notification_card::{render_toast, toast_icon};
use tokio::sync::mpsc;

use crate::borrowed_fd::BorrowedAsyncFd;
use crate::drawer_dismissal::{BarStrips, DismissalSurface};
use crate::handoff_session::Purpose;
use crate::instance::{
    AGENT_RELOAD_TIMEOUT, AgentReload, DrawerCommand, InstanceClaim, InstanceControl,
    InstanceRequest, acknowledge_agent_reload,
};
use crate::notifications::NotificationCommand;
use wayland_protocols::wp::viewporter::client::wp_viewporter::WpViewporter;

const POPUP_LEAVE_GRACE: Duration = Duration::from_millis(300);

#[derive(Default)]
struct PopupCloseTracker {
    pending: HashMap<(String, usize), Instant>,
}

impl PopupCloseTracker {
    fn schedule(&mut self, output_name: &str, panel_idx: usize, now: Instant) {
        self.pending
            .insert((output_name.to_owned(), panel_idx), now + POPUP_LEAVE_GRACE);
    }

    fn cancel(&mut self, output_name: &str, panel_idx: usize) {
        self.pending.remove(&(output_name.to_owned(), panel_idx));
    }

    fn take_expired(&mut self, now: Instant) -> Vec<(String, usize)> {
        let expired = self
            .pending
            .iter()
            .filter(|(_, deadline)| **deadline <= now)
            .map(|(owner, _)| owner.clone())
            .collect::<Vec<_>>();
        for owner in &expired {
            self.pending.remove(owner);
        }
        expired
    }

    fn clear(&mut self) {
        self.pending.clear();
    }
}

// ── Application state ─────────────────────────────────────────────────────────

/// Combined application + Wayland state, passed to every SCTK delegate callback.
struct AppState {
    /// HyprDeck application logic.
    app: App,

    // ── SCTK state ────────────────────────────────────────────────────────────
    registry_state: RegistryState,
    compositor_state: CompositorState,
    output_state: SctkOutputState,
    shm: Shm,
    layer_shell: LayerShell,
    seat_state: SeatState,

    /// Map from Wayland output connector name (e.g. "DP-2") to the WlOutput
    /// handle.  Populated as Wayland outputs are advertised.  Used to direct
    /// each panel's layer surface to the correct physical output.
    wl_outputs: HashMap<String, wl_output::WlOutput>,

    /// The active Wayland pointer object.  `None` until a seat with pointer
    /// capability is seen.
    pointer: Option<wl_pointer::WlPointer>,
    /// The active Wayland keyboard object.  `None` until a seat with keyboard
    /// capability is seen.
    keyboard: Option<wl_keyboard::WlKeyboard>,
    /// Surface that currently holds keyboard focus (a panel or popup surface).
    /// `None` while no HyprDeck surface is focused.
    keyboard_focus_surface: Option<wl_surface::WlSurface>,
    /// Current modifier state as [`keymod`] bitflags, updated from
    /// `update_modifiers` and attached to every dispatched key press.
    modifiers: u32,
    workspace_gesture: Option<(String, usize)>,
    switch_finished: Option<Instant>,
    /// Path to the Hyprland command socket, used when dispatching actions from popup events.
    hypr_socket: std::path::PathBuf,
    /// Notifications received by the D-Bus service. Surfaces are owned here
    /// because the Wayland queue must be manipulated on this event-loop task.
    notification_center: NotificationCenter,
    notification_history: hyprdeck_core::notification_history::NotificationHistory,
    notification_dbus: Option<zbus::Connection>,
    notification_surfaces: HashMap<u32, NotificationSurface>,
    notification_output: Option<String>,
    /// Popups scheduled to close after the pointer leaves their surface.
    /// A short grace period lets the pointer cross panel/popup surface seams.
    popup_close: PopupCloseTracker,
    viewporter: Option<WpViewporter>,
    drawer_dismissals: HashMap<String, DismissalSurface>,
    visible_handoff: Option<handoff_overlay::HandoffOverlay>,
    handoff: handoff_session::Controller,
    handoff_tx: mpsc::Sender<handoff_session::Message>,
}

/// One configured notification overlay. It intentionally does not reuse the
/// module-popup state: notifications have independent lifetime and stacking.
struct NotificationSurface {
    notification: Notification,
    output_name: String,
    layer_surface: LayerSurface,
    pool: SlotPool,
    width: u32,
    height: u32,
    buffer_scale: i32,
    configured: bool,
}

impl NotificationSurface {
    fn render(&mut self, theme: &hyprdeck_core::ThemeContext) {
        if !self.configured {
            return;
        }
        let scale = self.buffer_scale.max(1) as u32;
        let Some(width) = self
            .width
            .checked_mul(scale)
            .filter(|w| *w <= i32::MAX as u32 / 4)
        else {
            return;
        };
        let Some(height) = self
            .height
            .checked_mul(scale)
            .filter(|h| *h <= i32::MAX as u32)
        else {
            return;
        };
        let Some(mut canvas) = hyprdeck_core::Pixmap::new(width, height) else {
            return;
        };
        let icon = toast_icon(&self.notification);
        render_toast(&mut canvas, &self.notification, theme, icon.as_ref(), scale);
        let (buffer, data) = match self.pool.create_buffer(
            width as i32,
            height as i32,
            width as i32 * 4,
            wl_shm::Format::Argb8888,
        ) {
            Ok(pair) => pair,
            Err(error) => {
                error!(?error, "failed to allocate notification buffer");
                return;
            }
        };
        let source = canvas.data();
        for index in 0..(data.len().min(source.len()) / 4) {
            data[index * 4] = source[index * 4 + 2];
            data[index * 4 + 1] = source[index * 4 + 1];
            data[index * 4 + 2] = source[index * 4];
            data[index * 4 + 3] = source[index * 4 + 3];
        }
        let surface = self.layer_surface.wl_surface();
        if let Err(error) = buffer.attach_to(surface) {
            error!(?error, "failed to attach notification buffer");
            return;
        }
        surface.set_buffer_scale(scale as i32);
        surface.damage_buffer(0, 0, width as i32, height as i32);
        surface.commit();
    }
}

/// Pack SCTK keyboard modifiers into [`keymod`] bitflags.
///
/// Lock states (caps/num lock) are deliberately not represented.
fn pack_modifiers(m: &Modifiers) -> u32 {
    let mut bits = 0;
    if m.shift {
        bits |= keymod::SHIFT;
    }
    if m.ctrl {
        bits |= keymod::CTRL;
    }
    if m.alt {
        bits |= keymod::ALT;
    }
    if m.logo {
        bits |= keymod::LOGO;
    }
    bits
}

/// Layer margins are output-local; monitor desktop origins must never be added.
fn popup_axis_offset(center: f32, extent: u32, popup_extent: u32) -> f32 {
    let edge = 4.0;
    (center - popup_extent as f32 * 0.5)
        .clamp(edge, (extent as f32 - popup_extent as f32 - edge).max(edge))
}

const RUN_MODULE: &str = "menu_button";
const WORKSPACE_DRAWER: &str = "workspace_drawer";

fn uses_left_sidebar(popup: &hyprdeck_core::popup::PopupState) -> bool {
    // Only the Classic top bar's menu button has popup content; the older
    // layouts keep their configured external launcher action.
    matches!(
        popup.active_module.as_deref(),
        Some(RUN_MODULE | WORKSPACE_DRAWER | "daemon_bar" | hyprdeck_modules::daemons::ID)
    )
}

fn uses_sidebar(popup: &hyprdeck_core::popup::PopupState) -> bool {
    uses_left_sidebar(popup)
        || popup.active_group.as_deref() == Some(hyprdeck_modules::time_details::ID)
        || matches!(
            popup.active_module.as_deref(),
            Some(
                hyprdeck_modules::notification_drawer::ID
                    | hyprdeck_modules::quick_controls::ID
                    | hyprdeck_modules::widget_tray::ID
            )
        )
}

impl AppState {
    fn stop_visible_handoff(&mut self) {
        if let Some(mut overlay) = self.visible_handoff.take() {
            overlay.stop();
        }
        self.handoff.close();
        self.app.set_handoff_workspace(None);
    }

    fn reload_bar(
        &mut self,
        config_path: &std::path::Path,
        state: &hyprdeck_core::HyprState,
        qh: &QueueHandle<AppState>,
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        let config = resolve_config_theme(hyprdeck_core::Config::load_or_default(config_path)?);
        let theme = hyprdeck_themes::load_theme(&config.theme)?;
        info!(theme = %theme.name, "refreshing existing HyprDeck instance");

        self.stop_visible_handoff();
        self.close_all_popups();
        self.popup_close.clear();
        self.notification_surfaces.clear();
        self.notification_output = None;
        self.app.reload(config, theme);
        self.reconcile_output_topology(state, qh);
        self.app.tick_modules(chrono::Local::now(), state);
        self.sync_notification_surfaces(state, qh, true);
        Ok(())
    }

    /// Reconcile binary-owned Wayland panels with the latest authoritative
    /// Hyprland monitor snapshot.
    ///
    /// Socket monitor-add events contain no dimensions, and topology can
    /// change while the event socket reconnects. Running this against the
    /// hydrated state avoids creating 0x0 panels and repairs missed add/remove
    /// events once both Hyprland and Wayland advertise the output.
    fn reconcile_output_topology(
        &mut self,
        state: &hyprdeck_core::HyprState,
        qh: &QueueHandle<AppState>,
    ) -> bool {
        let desired_names: HashSet<&str> = state
            .monitors
            .iter()
            .map(|monitor| monitor.name.as_str())
            .collect();
        let stale = self
            .app
            .outputs
            .keys()
            .filter(|name| !desired_names.contains(name.as_str()))
            .cloned()
            .collect::<Vec<_>>();
        let mut changed = !stale.is_empty();
        for name in stale {
            self.app.remove_output(&name);
        }

        let available = state
            .monitors
            .iter()
            .filter(|monitor| monitor.width > 0 && monitor.height > 0)
            .filter_map(|monitor| {
                let output = self.wl_outputs.get(&monitor.name)?;
                // Layer-shell sizes and pointer coordinates use compositor logical units.
                let size = self
                    .output_state
                    .info(output)
                    .and_then(|info| info.logical_size)
                    .filter(|&(width, height)| width > 0 && height > 0);
                let (width, height) = match size {
                    Some((width, height)) => (width as u32, height as u32),
                    None => (monitor.width, monitor.height),
                };
                Some((monitor.name.clone(), width, height))
            })
            .collect::<Vec<_>>();
        for (name, width, height) in available {
            let needs_rebuild = self
                .app
                .outputs
                .get(&name)
                .is_none_or(|output| output.width != width || output.height != height);
            if needs_rebuild {
                self.app.remove_output(&name);
                self.app.add_output(name.clone(), width, height);
                if let Some(output) = self.app.outputs.get_mut(&name) {
                    for panel in &mut output.panels {
                        for module in &mut panel.modules {
                            module.connect_notification_history(&self.notification_history);
                        }
                    }
                }
                self.create_surfaces_for_output(&name, qh);
                changed = true;
            }
        }
        changed
    }

    fn panels_ready(&self) -> bool {
        let mut panels = self
            .app
            .outputs
            .values()
            .flat_map(|output| &output.panels)
            .peekable();
        panels.peek().is_some()
            && panels.all(|panel| panel.layer_surface.is_some() && panel.surface_configured)
    }

    fn announce_agent_reload(
        &mut self,
        metadata: &AgentReload,
        state: &hyprdeck_core::HyprState,
        qh: &QueueHandle<AppState>,
    ) {
        self.notification_center
            .notify_agent_reload(metadata.display_lines(), Instant::now());
        self.sync_notification_surfaces(state, qh, true);
        info!("posted local agent reload notice");
    }

    fn process_notification(&mut self, command: NotificationCommand) -> bool {
        let config = &self.app.config.notifications;
        match command {
            NotificationCommand::Notify(request) => {
                let change =
                    self.notification_center
                        .notify(request, config, std::time::Instant::now());
                debug!(?change, "notification queue updated");
                true
            }
            NotificationCommand::Close(id) => {
                self.notification_history.revoke_open(id);
                self.notification_center.close(id).is_some()
            }
            NotificationCommand::FoundWindow(target) => {
                self.notification_history.set_open_window(target);
                false
            }
            NotificationCommand::SenderGone(sender) => {
                self.notification_history.forget_sender(&sender);
                false
            }
        }
    }

    fn expire_notifications(&mut self) -> bool {
        let expired = self.notification_center.expire(std::time::Instant::now());
        if !expired.is_empty() {
            debug!(?expired, "expired notifications removed");
        }
        !expired.is_empty()
    }

    /// Resolve `focused`, `primary`, or an explicitly named target output.
    fn notification_target(&self, state: &hyprdeck_core::HyprState) -> Option<String> {
        let selected = self.app.config.notifications.monitor.as_str();
        let target = match selected {
            "focused" => state.focused_monitor.as_str(),
            // Hyprland does not expose an independent primary-output flag in
            // its monitor JSON. Its first monitor is the stable primary
            // fallback used by HyprDeck's daemon.
            "primary" => state
                .monitors
                .first()
                .map(|monitor| monitor.name.as_str())?,
            output => output,
        };
        self.app.outputs.get(target).and_then(|output| {
            // Avoid showing toast text through the translucent open drawer.
            // The model keeps its original deadline and its independent history.
            (!output.panels.iter().any(|panel| {
                panel.popup.active_module.as_deref()
                    == Some(hyprdeck_modules::notification_drawer::ID)
            }))
            .then(|| target.to_owned())
        })
    }

    fn sync_notification_surfaces(
        &mut self,
        state: &hyprdeck_core::HyprState,
        qh: &QueueHandle<AppState>,
        force: bool,
    ) {
        let target = self.notification_target(state);
        if !force && target == self.notification_output {
            return;
        }

        self.notification_surfaces.clear();
        self.notification_output = target.clone();
        let Some(output_name) = target else {
            return;
        };
        let Some(output) = self.app.outputs.get(&output_name) else {
            return;
        };
        let wl_output = self.wl_outputs.get(&output_name).cloned();
        let buffer_scale = wl_output
            .as_ref()
            .and_then(|out| self.output_state.info(out))
            .map_or(1, |info| info.scale_factor.max(1));
        let output_width = output.width;
        let config = self.app.config.notifications.clone();
        let notifications: Vec<Notification> = self
            .notification_center
            .visible(config.max_visible)
            .cloned()
            .collect();

        for (index, notification) in notifications.into_iter().enumerate() {
            let placement =
                notification_placement(&config, output_width, index, NOTIFICATION_HEIGHT);
            let surface = self.compositor_state.create_surface(qh);
            let layer = self.layer_shell.create_layer_surface(
                qh,
                surface,
                Layer::Overlay,
                Some("hyprdeck-notification"),
                wl_output.as_ref(),
            );
            let anchor = match placement.anchor {
                hyprdeck_core::NotificationAnchor::TopLeft
                | hyprdeck_core::NotificationAnchor::TopCenter => Anchor::TOP | Anchor::LEFT,
                hyprdeck_core::NotificationAnchor::TopRight => Anchor::TOP | Anchor::RIGHT,
                hyprdeck_core::NotificationAnchor::BottomLeft
                | hyprdeck_core::NotificationAnchor::BottomCenter => Anchor::BOTTOM | Anchor::LEFT,
                hyprdeck_core::NotificationAnchor::BottomRight => Anchor::BOTTOM | Anchor::RIGHT,
            };
            layer.set_anchor(anchor);
            layer.set_size(config.width, NOTIFICATION_HEIGHT);
            layer.set_exclusive_zone(-1);
            layer.set_keyboard_interactivity(KeyboardInteractivity::None);
            if notification.is_agent_reload() {
                if let Ok(empty) = Region::new(&self.compositor_state) {
                    layer.wl_surface().set_input_region(Some(empty.wl_region()));
                } else {
                    continue;
                }
            }
            layer.set_margin(
                placement.top,
                placement.right,
                placement.bottom,
                placement.left,
            );
            layer.commit();
            let pool_size = (config.width as usize * NOTIFICATION_HEIGHT as usize * 4).max(4096);
            let pool = match SlotPool::new(pool_size, &self.shm) {
                Ok(pool) => pool,
                Err(error) => {
                    error!(?error, "failed to allocate notification shared memory");
                    continue;
                }
            };
            self.notification_surfaces.insert(
                notification.id,
                NotificationSurface {
                    notification,
                    output_name: output_name.clone(),
                    layer_surface: layer,
                    pool,
                    width: config.width,
                    height: NOTIFICATION_HEIGHT,
                    buffer_scale,
                    configured: false,
                },
            );
        }
    }

    fn render_notification_surface(&mut self, id: u32) {
        let Some(output_name) = self
            .notification_surfaces
            .get(&id)
            .map(|surface| surface.output_name.clone())
        else {
            return;
        };
        let Some(theme) = self
            .app
            .outputs
            .get(&output_name)
            .and_then(|output| output.panels.first())
            .map(|panel| &panel.theme_ctx)
        else {
            return;
        };
        if let Some(surface) = self.notification_surfaces.get_mut(&id) {
            surface.render(theme);
        }
    }

    /// Create a Wayland `Overlay`-layer surface for a panel's popup.
    ///
    /// Called after `Panel::handle_input` returns [`InputResult::OpenPopup`].
    /// Reads the desired size from `panel.popup.content`, creates the surface,
    /// positions it adjacent to the panel edge, performs the initial empty commit
    /// to trigger a `configure`, and calls `Panel::attach_popup_surface` to hand
    /// over ownership.
    ///
    fn create_popup_surface_for_panel(
        &mut self,
        output_name: &str,
        panel_idx: usize,
        module_id: &str,
        module_bounds: Rect,
        qh: &QueueHandle<AppState>,
    ) {
        // ── Read desired size from popup content ──────────────────────────────
        let (width, height, edge, panel_w, panel_h, output_w, output_h, sidebar, left, preview) = {
            let Some(output) = self.app.outputs.get(output_name) else {
                return;
            };
            let panel = &output.panels[panel_idx];
            let Some(content) = &panel.popup.content else {
                warn!(
                    "open_popup called but popup.content is None for '{}'",
                    module_id
                );
                return;
            };
            let size = content.desired_size(&panel.theme_ctx);
            let (max_width, max_height) = match panel.edge {
                Edge::Top | Edge::Bottom => (
                    output.width.saturating_sub(8).max(1),
                    output
                        .height
                        .saturating_sub(panel.surface_height + 8)
                        .max(1),
                ),
                Edge::Left | Edge::Right => (
                    output.width.saturating_sub(panel.surface_width + 8).max(1),
                    output.height.saturating_sub(8).max(1),
                ),
            };
            let w = (size.width.ceil() as u32).clamp(1, max_width);
            let sidebar = uses_sidebar(&panel.popup) && panel.edge == Edge::Top;
            let h = if sidebar {
                let bottom = output
                    .panels
                    .iter()
                    .filter(|p| p.edge == Edge::Bottom)
                    .map(|p| p.surface_height)
                    .max()
                    .unwrap_or(0);
                output
                    .height
                    .saturating_sub(panel.surface_height)
                    .saturating_sub(bottom)
                    .max(1)
            } else {
                (size.height.ceil() as u32).clamp(1, max_height)
            };
            (
                w,
                h,
                panel.edge,
                panel.surface_width,
                panel.surface_height,
                output.width,
                output.height,
                sidebar,
                sidebar && uses_left_sidebar(&panel.popup),
                panel.popup.is_hover_preview,
            )
        };

        let wl_output = self.wl_outputs.get(output_name).cloned();

        let scale = wl_output
            .as_ref()
            .and_then(|out| self.output_state.info(out))
            .map_or(1, |info| info.scale_factor.max(1));

        let side = sidebar.then_some(if left {
            SidebarSide::Left
        } else {
            SidebarSide::Right
        });
        {
            let panel = &mut self.app.outputs.get_mut(output_name).unwrap().panels[panel_idx];
            if side.is_some()
                && panel.popup.sidebar_side == side
                && let Some(layer) = &panel.popup.layer_surface
                && !preview
            {
                let popup_x = if left {
                    0.
                } else {
                    output_w.saturating_sub(width) as f32
                };
                layer.set_size(width, height);
                layer.set_margin(panel_h as i32, 0, 0, 0);
                layer.set_keyboard_interactivity(if left {
                    KeyboardInteractivity::Exclusive
                } else {
                    KeyboardInteractivity::OnDemand
                });
                layer.commit();
                panel.popup.resize_logical(width, height);
                let bounds = panel
                    .popup_trigger_bounds(module_bounds)
                    .into_iter()
                    .map(|r| Rect::new(r.x - popup_x, r.y - panel_h as f32, r.width, r.height))
                    .collect();
                panel.popup.set_trigger_bounds(bounds);
                debug!(
                    "Reused sidebar surface for module '{}' on '{}'",
                    module_id, output_name
                );
                return;
            }
            panel.popup.detach_surface();
        }

        // ── Create the wl_surface and layer surface ───────────────────────────
        let surface = self.compositor_state.create_surface(qh);
        let layer = self.layer_shell.create_layer_surface(
            qh,
            surface,
            Layer::Overlay,
            Some("hyprdeck-popup"),
            wl_output.as_ref(),
        );

        // Fixed size — no exclusive zone (overlay must not push other surfaces).
        layer.set_size(width, height);
        // Use -1 so this surface is NOT repositioned to accommodate other surfaces'
        // exclusive zones (e.g. the panel's own reserved strip).  With zone=0 the
        // compositor would add the panel's exclusive-zone offset ON TOP of our margin,
        // placing the popup too far from the bar.  With zone=-1 our margins are always
        // measured from the raw output edge, which is what we want.
        layer.set_exclusive_zone(-1);

        // OnDemand keyboard focus so popups can take key input (e.g. Esc to close).
        if preview {
            if let Ok(empty) = Region::new(&self.compositor_state) {
                layer.wl_surface().set_input_region(Some(empty.wl_region()));
            } else {
                self.close_all_popups();
                return;
            }
        }
        layer.set_keyboard_interactivity(if preview {
            KeyboardInteractivity::None
        } else if left
            && (module_id != "daemon_bar"
                || self.app.outputs[output_name].panels[panel_idx]
                    .popup
                    .view_key()
                    .is_some())
        {
            KeyboardInteractivity::Exclusive
        } else {
            // The daemon drawer isn't a search field. Let focus dispatches
            // reach another workspace without waiting for an exclusive grab.
            KeyboardInteractivity::OnDemand
        });

        // Anchor and margin place the popup flush against the panel surface,
        // with the popup's cross-axis centre aligned on the triggering module.
        // Clamp to keep the popup fully on-screen (4px margin from output edge).
        let (popup_x, popup_y) = match edge {
            Edge::Top if left => {
                layer.set_anchor(Anchor::TOP | Anchor::LEFT);
                layer.set_margin(panel_h as i32, 0, 0, 0);
                (0., panel_h as f32)
            }
            Edge::Top if sidebar => {
                layer.set_anchor(Anchor::TOP | Anchor::RIGHT);
                layer.set_margin(panel_h as i32, 0, 0, 0);
                (output_w.saturating_sub(width) as f32, panel_h as f32)
            }
            Edge::Top => {
                layer.set_anchor(Anchor::TOP | Anchor::LEFT);

                let module_center_x = module_bounds.x + module_bounds.width / 2.0;
                let popup_left = popup_axis_offset(module_center_x, output_w, width);

                let margin_top = panel_h as i32;
                let margin_left = popup_left as i32;
                info!(
                    "Popup position: top bar, module_center_x={:.0}, popup_left={:.0}, margin_top={}, margin_left={}",
                    module_center_x, popup_left, margin_top, margin_left
                );
                layer.set_margin(margin_top, 0, 0, margin_left);
                (popup_left, panel_h as f32)
            }
            Edge::Bottom => {
                layer.set_anchor(Anchor::BOTTOM | Anchor::LEFT);

                let module_center_x = module_bounds.x + module_bounds.width / 2.0;
                let popup_left = popup_axis_offset(module_center_x, output_w, width);

                let margin_bottom = panel_h as i32;
                let margin_left = popup_left as i32;
                info!(
                    "Popup position: bottom bar, popup_left={:.0}, margin_bottom={}, margin_left={}",
                    popup_left, margin_bottom, margin_left
                );
                layer.set_margin(0, 0, margin_bottom, margin_left);
                (popup_left, -(height as f32))
            }
            Edge::Left => {
                layer.set_anchor(Anchor::LEFT | Anchor::TOP);

                let module_center_y = module_bounds.y + module_bounds.height / 2.0;
                let popup_top = popup_axis_offset(module_center_y, output_h, height);

                let margin_left = panel_w as i32;
                let margin_top = popup_top as i32;
                info!(
                    "Popup position: left bar, popup_top={:.0}, margin_top={}, margin_left={}",
                    popup_top, margin_top, margin_left
                );
                layer.set_margin(margin_top, 0, 0, margin_left);
                (panel_w as f32, popup_top)
            }
            Edge::Right => {
                layer.set_anchor(Anchor::RIGHT | Anchor::TOP);

                let module_center_y = module_bounds.y + module_bounds.height / 2.0;
                let popup_top = popup_axis_offset(module_center_y, output_h, height);

                let margin_right = panel_w as i32;
                let margin_top = popup_top as i32;
                info!(
                    "Popup position: right bar, popup_top={:.0}, margin_top={}, margin_right={}",
                    popup_top, margin_top, margin_right
                );
                layer.set_margin(margin_top, margin_right, 0, 0);
                (-(width as f32), popup_top)
            }
        };

        // Initial empty commit → compositor sends configure.
        layer.commit();
        info!(
            "Created popup surface {}x{} for module '{}' on '{}'",
            width, height, module_id, output_name
        );

        // ── Allocate SHM pool ─────────────────────────────────────────────────
        let pool_size = ((width * height * 4) as usize).max(4096);
        let pool = match SlotPool::new(pool_size, &self.shm) {
            Ok(p) => p,
            Err(e) => {
                error!("Failed to allocate popup shm pool: {}", e);
                self.close_all_popups();
                return;
            }
        };

        // ── Hand ownership to the panel's PopupState ──────────────────────────
        let output = self.app.outputs.get_mut(output_name).unwrap();
        output.panels[panel_idx].popup.set_buffer_scale(scale);
        output.panels[panel_idx].attach_popup_surface(layer, pool, width, height);
        let panel = &mut output.panels[panel_idx];
        panel.popup.sidebar_side = side;
        let bounds = panel
            .popup_trigger_bounds(module_bounds)
            .into_iter()
            .map(|r| Rect::new(r.x - popup_x, r.y - popup_y, r.width, r.height))
            .collect();
        panel.popup.set_trigger_bounds(bounds);
    }

    /// Process an [`InputResult`] that was returned by a panel's `handle_input`.
    ///
    /// Creates or destroys popup Wayland surfaces as needed and flushes the
    /// Wayland connection.  Returns the event queue so the caller can flush.
    ///
    fn handle_input_result(
        &mut self,
        result: InputResult,
        output_name: &str,
        panel_idx: usize,
        qh: &QueueHandle<AppState>,
    ) {
        match result {
            InputResult::OpenPopup {
                module_id,
                module_bounds,
            } => {
                self.workspace_gesture = None;
                self.popup_close.clear();
                for (name, output) in &mut self.app.outputs {
                    for (index, panel) in output.panels.iter_mut().enumerate() {
                        if name != output_name || index != panel_idx {
                            panel.popup.close();
                        }
                    }
                }
                // Map dismissal covers before rendering the drawer’s first,
                // potentially expensive frame on the same Wayland queue.
                self.sync_drawer_dismissals(qh);
                self.create_popup_surface_for_panel(
                    output_name,
                    panel_idx,
                    &module_id,
                    module_bounds,
                    qh,
                );
            }
            InputResult::ClosePopup => {
                // Toggling off must not reveal another drawer.
                self.close_all_popups();
                debug!("Popup closed for panel {} on '{}'", panel_idx, output_name);
            }
            InputResult::Action(action) => {
                info!("Module action: {:?}", action);
                let hypr_socket = self.hypr_socket.clone();
                tokio::spawn(async move {
                    if let Err(e) = dispatch_action(&action, &hypr_socket).await {
                        warn!("Module action dispatch failed: {}", e);
                    }
                });
            }
            InputResult::None => {}
        }
    }

    fn dispatch_panel_press(
        &mut self,
        output_name: &str,
        panel_idx: usize,
        input: InputEvent,
        qh: &QueueHandle<AppState>,
    ) {
        let result =
            self.app.outputs.get_mut(output_name).unwrap().panels[panel_idx].handle_input(input);
        if matches!(result, InputResult::None | InputResult::Action(_)) {
            self.close_all_popups();
        }
        self.handle_input_result(result, output_name, panel_idx, qh);
    }

    /// Find the (output_name, panel_index) pair that owns the given `wl_surface`.
    ///
    /// Searches panel layer surfaces only (not popup surfaces).  Used in
    /// [`PointerHandler::pointer_frame`] to route events to the correct panel.
    fn find_panel_for_surface(&self, surface: &wl_surface::WlSurface) -> Option<(String, usize)> {
        let target_id = surface.id();
        for (output_name, output) in &self.app.outputs {
            for (panel_idx, panel) in output.panels.iter().enumerate() {
                if let Some(layer) = &panel.layer_surface
                    && layer.wl_surface().id() == target_id
                {
                    return Some((output_name.clone(), panel_idx));
                }
            }
        }
        None
    }

    /// Find the (output_name, panel_index) pair whose popup surface matches the given `wl_surface`.
    ///
    /// Used in [`PointerHandler::pointer_frame`] to route pointer events that land
    /// on a popup overlay surface to the correct panel's popup content.
    fn find_popup_owner(&self, surface: &wl_surface::WlSurface) -> Option<(String, usize)> {
        let target_id = surface.id();
        for (output_name, output) in &self.app.outputs {
            for (panel_idx, panel) in output.panels.iter().enumerate() {
                if panel.popup.surface_id() == Some(target_id.clone()) {
                    return Some((output_name.clone(), panel_idx));
                }
            }
        }
        None
    }

    /// Sync outside-click surfaces only while one side drawer is mapped.
    fn sync_drawer_dismissals(&mut self, qh: &QueueHandle<AppState>) {
        let drawer_requested = self.app.outputs.values().any(|output| {
            output
                .panels
                .iter()
                .any(|panel| panel.popup.is_open() && uses_sidebar(&panel.popup))
        });
        if !drawer_requested {
            self.drawer_dismissals.clear();
            return;
        }
        let Some(viewporter) = &self.viewporter else {
            return;
        };
        self.drawer_dismissals
            .retain(|name, _| self.wl_outputs.contains_key(name));
        for (name, output) in &self.wl_outputs {
            let strips = self
                .app
                .outputs
                .get(name)
                .map_or_else(BarStrips::default, |o| BarStrips::for_panels(&o.panels));
            let result = if let Some(surface) = self.drawer_dismissals.get_mut(name) {
                surface.set_strips(&self.compositor_state, strips)
            } else {
                DismissalSurface::new(self, qh, output, viewporter, strips).map(|surface| {
                    self.drawer_dismissals.insert(name.clone(), surface);
                })
            };
            if let Err(error) = result {
                warn!(%name, %error, "could not protect drawer click-away; closing drawer");
                self.close_all_popups();
                break;
            }
        }
    }

    fn drawer_shortcut(
        &mut self,
        command: DrawerCommand,
        monitor: &str,
        qh: &QueueHandle<AppState>,
    ) {
        if matches!(command, DrawerCommand::CommitWindow) {
            self.commit_workspace_switch();
            return;
        }
        let is_run = matches!(command, DrawerCommand::ToggleRun);
        let is_daemons = matches!(command, DrawerCommand::ToggleDaemons);
        if is_daemons {
            self.workspace_gesture = None;
        }
        if is_run && self.workspace_gesture.is_some() {
            self.commit_workspace_switch();
            return;
        }
        // A compositor Super-release shortcut and the exclusive surface can both
        // observe the same release. Never open Run after committing that chord.
        if is_run
            && self
                .switch_finished
                .is_some_and(|when| when.elapsed() < Duration::from_millis(180))
        {
            return;
        }
        let id = if is_run { RUN_MODULE } else { WORKSPACE_DRAWER };
        let find = |name: &str, output: &hyprdeck_core::OutputState| {
            output.panels.iter().enumerate().find_map(|(index, panel)| {
                if panel.edge != Edge::Top {
                    return None;
                }
                let has = |target| {
                    panel
                        .modules
                        .iter()
                        .any(|m| m.id() == target && m.has_popup())
                };
                if has(id) {
                    Some((name.to_owned(), index, id))
                } else if is_daemons && has(hyprdeck_modules::daemons::ID) {
                    Some((name.to_owned(), index, hyprdeck_modules::daemons::ID))
                } else {
                    None
                }
            })
        };
        let target = self
            .workspace_gesture
            .clone()
            .filter(|(name, index)| {
                !is_run
                    && !is_daemons
                    && self.app.outputs.get(name).is_some_and(|out| {
                        out.panels.get(*index).is_some_and(|p| {
                            p.popup.active_module.as_deref() == Some(WORKSPACE_DRAWER)
                                || p.popup.active_group.as_deref()
                                    == Some(hyprdeck_modules::workspace_drawer::APPS_GROUP)
                        })
                    })
            })
            .map(|(name, index)| (name, index, WORKSPACE_DRAWER))
            .or_else(|| {
                self.app
                    .outputs
                    .get(monitor)
                    .and_then(|output| find(monitor, output))
            })
            .or_else(|| {
                self.app
                    .outputs
                    .iter()
                    .find_map(|(name, out)| find(name, out))
            });
        let Some((name, idx, id)) = target else {
            return;
        };
        let panel = &mut self.app.outputs.get_mut(&name).unwrap().panels[idx];
        let apps = panel.popup.active_group.as_deref()
            == Some(hyprdeck_modules::workspace_drawer::APPS_GROUP);
        let is_open =
            panel.popup.active_module.as_deref() == Some(id) || (id == WORKSPACE_DRAWER && apps);
        let view = if is_daemons {
            hyprdeck_modules::workspace_drawer::DAEMONS_VIEW
        } else {
            hyprdeck_modules::workspace_drawer::APPS_GROUP
        };
        if is_open && (is_run || (is_daemons && (!apps || panel.popup.view_key() == Some(view)))) {
            self.close_all_popups();
            return;
        }
        if is_open && apps && id == WORKSPACE_DRAWER {
            panel.popup.select_view(view);
        } else if !is_open {
            let Some(bounds) = panel.last_layout.as_ref().and_then(|layout| {
                layout
                    .module_bounds
                    .iter()
                    .find(|(key, _)| key == id)
                    .map(|(_, bounds)| *bounds)
            }) else {
                return;
            };
            let Some(module) = panel.modules.iter().find(|m| m.id() == id) else {
                return;
            };
            let Some(content) = module.grouped_popup_content(&panel.modules) else {
                return;
            };
            let group = module.popup_group().map(str::to_owned);
            panel.popup.replace_content(id.to_owned(), content);
            panel.popup.active_group = group;
            if id == WORKSPACE_DRAWER {
                panel.popup.select_view(view);
            }
            panel.dirty = true;
            self.handle_input_result(
                InputResult::OpenPopup {
                    module_id: id.to_owned(),
                    module_bounds: bounds,
                },
                &name,
                idx,
                qh,
            );
        }
        if !is_run && !is_daemons {
            self.workspace_gesture = Some((name.clone(), idx));
            self.dispatch_popup_event(
                &name,
                idx,
                InputEvent::KeyPress {
                    key: 0xff09,
                    modifiers: keymod::LOGO
                        | if matches!(command, DrawerCommand::PreviousWindow) {
                            keymod::SHIFT
                        } else {
                            0
                        },
                },
            );
        }
    }

    fn commit_workspace_switch(&mut self) {
        let Some((name, idx)) = self.workspace_gesture.take() else {
            return;
        };
        self.switch_finished = Some(Instant::now());
        let open = self
            .app
            .outputs
            .get(&name)
            .and_then(|out| out.panels.get(idx))
            .is_some_and(|panel| {
                panel.popup.active_module.as_deref() == Some(WORKSPACE_DRAWER)
                    || panel.popup.active_group.as_deref()
                        == Some(hyprdeck_modules::workspace_drawer::APPS_GROUP)
            });
        if open {
            self.dispatch_popup_event(
                &name,
                idx,
                InputEvent::KeyPress {
                    key: 0xff0d,
                    modifiers: keymod::LOGO,
                },
            );
        }
    }

    /// Close every open popup across all outputs and panels.
    fn close_all_popups(&mut self) {
        self.workspace_gesture = None;
        self.drawer_dismissals.clear();
        self.popup_close.clear();
        for output in self.app.outputs.values_mut() {
            for panel in &mut output.panels {
                if panel.popup.active_module.is_some() {
                    panel.popup.close();
                }
            }
        }
    }

    fn tick_hover_preview(&mut self, qh: &QueueHandle<AppState>) {
        if self
            .app
            .outputs
            .values()
            .any(|out| out.panels.iter().any(|p| p.popup.active_module.is_some()))
        {
            return;
        }
        let now = Instant::now();
        let result = self.app.outputs.iter_mut().find_map(|(output, out)| {
            out.panels.iter_mut().enumerate().find_map(|(i, p)| {
                p.open_hover_preview(now)
                    .map(|result| (output.clone(), i, result))
            })
        });
        if let Some((output, i, result)) = result {
            self.handle_input_result(result, &output, i, qh);
        }
    }

    fn close_expired_popups(&mut self) {
        for (output_name, panel_idx) in self.popup_close.take_expired(Instant::now()) {
            let Some(panel) = self
                .app
                .outputs
                .get_mut(&output_name)
                .and_then(|output| output.panels.get_mut(panel_idx))
            else {
                continue;
            };
            let dragging = panel
                .popup
                .content
                .as_ref()
                .is_some_and(|content| content.is_dragging());
            if !dragging {
                debug!(%output_name, panel_idx, "closing popup after pointer-leave grace period");
                panel.popup.close();
            }
        }
    }

    /// Dispatch an [`InputEvent`] to the active popup content of the specified panel.
    ///
    /// Constructs bounds from the popup's current pixel dimensions and forwards
    /// the event via `PopupState::handle_event`.  If the popup returns an
    /// [`PopupEventResult::Action`], the popup is closed and the action is
    /// dispatched in a background tokio task.
    fn dispatch_popup_event(&mut self, output_name: &str, panel_idx: usize, event: InputEvent) {
        let hypr_socket = self.hypr_socket.clone();

        let Some(output) = self.app.outputs.get_mut(output_name) else {
            return;
        };
        let Some(panel) = output.panels.get_mut(panel_idx) else {
            return;
        };

        let bounds = Rect::new(
            0.0,
            0.0,
            panel.popup.width as f32,
            panel.popup.height as f32,
        );

        let result = panel.popup.handle_event(&event, bounds);

        match result {
            Some(PopupEventResult::Action(action)) => {
                info!("Popup action: {:?}", action);
                panel.popup.close();
                tokio::spawn(async move {
                    if let Err(e) = dispatch_action(&action, &hypr_socket).await {
                        warn!("Popup action dispatch failed: {}", e);
                    }
                });
            }
            Some(PopupEventResult::OpenNotification(key)) => {
                if let (Some(connection), Some(target)) = (
                    self.notification_dbus.clone(),
                    self.notification_history.open_target(key),
                ) {
                    panel.popup.close();
                    tokio::spawn(async move {
                        if !notifications::open_notification(&connection, &hypr_socket, target)
                            .await
                        {
                            debug!("notification no longer had an available Open target");
                        }
                    });
                }
            }
            Some(PopupEventResult::Close) => panel.popup.close(),
            Some(PopupEventResult::Handled | PopupEventResult::Ignored) | None => {}
        }
    }

    /// Create Wayland layer surfaces for all panels of a newly-added output.
    ///
    /// Panels that already have a surface are skipped.  A `SlotPool` is
    /// allocated for each new surface.  The initial empty commit is performed
    /// here to signal the compositor that the surface is ready, so it will
    /// send a `configure` event.
    fn create_surfaces_for_output(&mut self, name: &str, qh: &QueueHandle<AppState>) {
        // Collect the info we need without holding a borrow on app.outputs.
        let Some(output) = self.app.outputs.get(name) else {
            return;
        };
        // Clone the WlOutput handle so we don't hold a borrow on self.wl_outputs
        // while also borrowing other fields.
        let wl_output = self.wl_outputs.get(name).cloned();

        let scale = wl_output
            .as_ref()
            .and_then(|out| self.output_state.info(out))
            .map_or(1, |info| info.scale_factor.max(1));

        let panel_info: Vec<(usize, Edge, u32, u32)> = output
            .panels
            .iter()
            .enumerate()
            .filter(|(_, p)| p.layer_surface.is_none())
            .map(|(i, p)| (i, p.edge, p.surface_width, p.surface_height))
            .collect();

        // All borrows of self.app.outputs end here (panel_info owns Copy data).

        if panel_info.is_empty() {
            return;
        }

        // Create surfaces (uses self.compositor_state / self.layer_shell / self.shm).
        let mut new_surfaces: Vec<(LayerSurface, SlotPool)> = Vec::new();
        for &(_, edge, w, h) in &panel_info {
            let surface = self.compositor_state.create_surface(qh);

            let layer = self.layer_shell.create_layer_surface(
                qh,
                surface,
                Layer::Top,
                Some("hyprdeck"),
                wl_output.as_ref(),
            );

            // Anchor to the appropriate screen edge; span the full perpendicular axis.
            let anchor = match edge {
                Edge::Top => Anchor::TOP | Anchor::LEFT | Anchor::RIGHT,
                Edge::Bottom => Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT,
                Edge::Left => Anchor::LEFT | Anchor::TOP | Anchor::BOTTOM,
                Edge::Right => Anchor::RIGHT | Anchor::TOP | Anchor::BOTTOM,
            };
            layer.set_anchor(anchor);

            // For horizontal panels set width=0 (fill available) and a fixed
            // height.  For vertical panels set a fixed width and height=0.
            let (set_w, set_h) = match edge {
                Edge::Top | Edge::Bottom => (0, h),
                Edge::Left | Edge::Right => (w, 0),
            };
            layer.set_size(set_w, set_h);

            let excl = match edge {
                Edge::Top | Edge::Bottom => h as i32,
                Edge::Left | Edge::Right => w as i32,
            };
            layer.set_exclusive_zone(excl);

            // OnDemand: the compositor grants keyboard focus when the user
            // clicks the panel and returns it to normal windows on click-away.
            layer.set_keyboard_interactivity(KeyboardInteractivity::OnDemand);

            // CRITICAL: initial empty commit — tells the compositor the surface
            // is ready and triggers the configure event.
            layer.commit();

            info!("Created layer surface for {} edge {:?}", name, edge);
            debug!("Initial empty commit for surface");

            let pool_size = (w as usize * h as usize * (scale as usize).pow(2) * 4).max(4096);
            let pool = SlotPool::new(pool_size, &self.shm).expect("Failed to allocate shm pool");

            new_surfaces.push((layer, pool));
        }

        // Attach the new surfaces to their panels.
        let output = self.app.outputs.get_mut(name).unwrap();
        for ((idx, _, _, _), (layer, pool)) in panel_info.iter().zip(new_surfaces) {
            output.panels[*idx].set_buffer_scale(scale);
            output.panels[*idx].layer_surface = Some(layer);
            output.panels[*idx].surface_configured = false;
            output.panels[*idx].pool = Some(pool);
        }
    }
}

// ── SCTK delegate trait implementations ──────────────────────────────────────

impl SeatHandler for AppState {
    fn seat_state(&mut self) -> &mut SeatState {
        &mut self.seat_state
    }

    fn new_seat(&mut self, _conn: &Connection, _qh: &QueueHandle<Self>, seat: wl_seat::WlSeat) {
        info!("SEAT New seat: {:?}", seat.id());
    }

    fn new_capability(
        &mut self,
        _conn: &Connection,
        qh: &QueueHandle<Self>,
        seat: wl_seat::WlSeat,
        capability: Capability,
    ) {
        info!("SEAT New capability: {:?}", capability);
        if capability == Capability::Pointer && self.pointer.is_none() {
            match self.seat_state.get_pointer(qh, &seat) {
                Ok(ptr) => {
                    info!("SEAT Created pointer {:?}", ptr.id());
                    self.pointer = Some(ptr);
                }
                Err(e) => {
                    error!("SEAT Failed to create pointer: {}", e);
                }
            }
        }
        if capability == Capability::Keyboard && self.keyboard.is_none() {
            match self.seat_state.get_keyboard(qh, &seat, None) {
                Ok(kbd) => {
                    info!("SEAT Created keyboard {:?}", kbd.id());
                    self.keyboard = Some(kbd);
                }
                Err(e) => {
                    error!("SEAT Failed to create keyboard: {}", e);
                }
            }
        }
    }

    fn remove_capability(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _seat: wl_seat::WlSeat,
        capability: Capability,
    ) {
        info!("SEAT Capability removed: {:?}", capability);
        if capability == Capability::Pointer {
            self.pointer = None;
        }
        if capability == Capability::Keyboard {
            self.keyboard = None;
            self.keyboard_focus_surface = None;
            self.modifiers = 0;
        }
    }

    fn remove_seat(&mut self, _conn: &Connection, _qh: &QueueHandle<Self>, seat: wl_seat::WlSeat) {
        info!("SEAT Seat removed: {:?}", seat.id());
        self.pointer = None;
        self.keyboard = None;
        self.keyboard_focus_surface = None;
        self.modifiers = 0;
    }
}

impl KeyboardHandler for AppState {
    fn enter(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _keyboard: &wl_keyboard::WlKeyboard,
        surface: &wl_surface::WlSurface,
        _serial: u32,
        _raw: &[u32],
        _keysyms: &[Keysym],
    ) {
        debug!("KEYBOARD Enter surface {:?}", surface.id());
        self.keyboard_focus_surface = Some(surface.clone());
    }

    fn leave(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _keyboard: &wl_keyboard::WlKeyboard,
        surface: &wl_surface::WlSurface,
        _serial: u32,
    ) {
        debug!("KEYBOARD Leave surface {:?}", surface.id());
        self.keyboard_focus_surface = None;
    }

    fn press_key(
        &mut self,
        _conn: &Connection,
        qh: &QueueHandle<Self>,
        _keyboard: &wl_keyboard::WlKeyboard,
        _serial: u32,
        event: KeyEvent,
    ) {
        debug!("KEYBOARD Press keysym {:?}", event.keysym);
        let Some(surface) = self.keyboard_focus_surface.clone() else {
            return;
        };
        let printable = event.utf8.as_deref().and_then(|text| {
            let mut chars = text.chars();
            let c = chars.next()?;
            (!c.is_control() && chars.next().is_none()).then_some(c)
        });
        let key = printable.map_or(event.keysym.raw(), |c| {
            let code = u32::from(c);
            if code <= 0xff {
                code
            } else {
                0x0100_0000 | code
            }
        });
        let input = InputEvent::KeyPress {
            key,
            modifiers: self.modifiers,
        };

        if let Some((output_name, panel_idx)) = self.find_popup_owner(&surface) {
            // Give a focused menu or search field first refusal on Escape.
            // If it has no nested state, dismiss the drawer globally.
            if event.keysym == Keysym::Escape {
                let used = self
                    .app
                    .outputs
                    .get_mut(&output_name)
                    .and_then(|o| o.panels.get_mut(panel_idx))
                    .is_some_and(|panel| {
                        let bounds =
                            Rect::new(0., 0., panel.popup.width as f32, panel.popup.height as f32);
                        matches!(
                            panel.popup.handle_event(&input, bounds),
                            Some(PopupEventResult::Handled)
                        )
                    });
                if !used {
                    self.close_all_popups();
                }
                return;
            }
            self.dispatch_popup_event(&output_name, panel_idx, input);
        } else if let Some((output_name, panel_idx)) = self.find_panel_for_surface(&surface) {
            if event.keysym == Keysym::Escape
                && self.app.outputs[&output_name].panels[panel_idx]
                    .popup
                    .is_open()
            {
                self.close_all_popups();
                return;
            }
            let result = {
                let output = self.app.outputs.get_mut(&output_name).unwrap();
                output.panels[panel_idx].handle_input(input)
            };
            self.handle_input_result(result, &output_name, panel_idx, qh);
        }
    }

    fn release_key(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _keyboard: &wl_keyboard::WlKeyboard,
        _serial: u32,
        event: KeyEvent,
    ) {
        if matches!(event.keysym, Keysym::Super_L | Keysym::Super_R) {
            self.commit_workspace_switch();
        }
    }

    fn repeat_key(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _keyboard: &wl_keyboard::WlKeyboard,
        _serial: u32,
        _event: KeyEvent,
    ) {
        // Key repeat is not requested (plain get_keyboard, no repeat source).
    }

    fn update_modifiers(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _keyboard: &wl_keyboard::WlKeyboard,
        _serial: u32,
        modifiers: Modifiers,
        _raw_modifiers: RawModifiers,
        _layout: u32,
    ) {
        let had_logo = self.modifiers & keymod::LOGO != 0;
        self.modifiers = pack_modifiers(&modifiers);
        if had_logo && !modifiers.logo {
            self.commit_workspace_switch();
        }
        trace!("KEYBOARD Modifiers {:#06b}", self.modifiers);
    }
}

impl PointerHandler for AppState {
    fn pointer_frame(
        &mut self,
        _conn: &Connection,
        qh: &QueueHandle<Self>,
        _pointer: &wl_pointer::WlPointer,
        events: &[PointerEvent],
    ) {
        for event in events {
            match &event.kind {
                PointerEventKind::Enter { .. } => {
                    if let Some((output_name, panel_idx)) =
                        self.find_panel_for_surface(&event.surface)
                    {
                        self.popup_close.cancel(&output_name, panel_idx);
                        let output = self.app.outputs.get_mut(&output_name).unwrap();
                        let panel = &mut output.panels[panel_idx];
                        panel.on_cursor_enter();
                        let _ = panel.handle_input(InputEvent::MouseMove {
                            x: event.position.0 as f32,
                            y: event.position.1 as f32,
                        });
                    } else if let Some((output_name, panel_idx)) =
                        self.find_popup_owner(&event.surface)
                    {
                        self.popup_close.cancel(&output_name, panel_idx);
                        if self
                            .app
                            .outputs
                            .get(&output_name)
                            .and_then(|out| out.panels.get(panel_idx))
                            .is_some_and(|p| uses_sidebar(&p.popup))
                        {
                            let input = InputEvent::MouseMove {
                                x: event.position.0 as f32,
                                y: event.position.1 as f32,
                            };
                            self.dispatch_popup_event(&output_name, panel_idx, input);
                        }
                    }
                }

                PointerEventKind::Leave { .. } => {
                    if let Some((output_name, panel_idx)) =
                        self.find_panel_for_surface(&event.surface)
                    {
                        let output = self.app.outputs.get_mut(&output_name).unwrap();
                        output.panels[panel_idx].on_cursor_leave();
                    } else if let Some((output_name, panel_idx)) =
                        self.find_popup_owner(&event.surface)
                    {
                        if let Some(panel) = self
                            .app
                            .outputs
                            .get_mut(&output_name)
                            .and_then(|o| o.panels.get_mut(panel_idx))
                        {
                            panel.popup.pointer_left();
                        }
                        // Do not close immediately: separate Wayland surfaces can
                        // emit a brief leave while the pointer crosses their seam.
                        let is_dragging = self
                            .app
                            .outputs
                            .get(&output_name)
                            .and_then(|o| o.panels.get(panel_idx))
                            .and_then(|p| p.popup.content.as_ref())
                            .map(|c| c.is_dragging())
                            .unwrap_or(false);
                        let sidebar = self
                            .app
                            .outputs
                            .get(&output_name)
                            .and_then(|out| out.panels.get(panel_idx))
                            .is_some_and(|panel| uses_sidebar(&panel.popup));
                        if !is_dragging && !sidebar {
                            self.popup_close
                                .schedule(&output_name, panel_idx, Instant::now());
                        }
                    }
                }

                PointerEventKind::Motion { .. } => {
                    if let Some((output_name, panel_idx)) =
                        self.find_panel_for_surface(&event.surface)
                    {
                        let input = InputEvent::MouseMove {
                            x: event.position.0 as f32,
                            y: event.position.1 as f32,
                        };
                        let output = self.app.outputs.get_mut(&output_name).unwrap();
                        let _ = output.panels[panel_idx].handle_input(input);
                    } else if let Some((output_name, panel_idx)) =
                        self.find_popup_owner(&event.surface)
                    {
                        self.popup_close.cancel(&output_name, panel_idx);
                        let input = InputEvent::MouseMove {
                            x: event.position.0 as f32,
                            y: event.position.1 as f32,
                        };
                        self.dispatch_popup_event(&output_name, panel_idx, input);
                    }
                }

                PointerEventKind::Press { button, .. } => {
                    let id = event.surface.id();
                    if let Some(surface) = self
                        .notification_surfaces
                        .values()
                        .find(|surface| surface.layer_surface.wl_surface().id() == id)
                    {
                        if *button == BTN_LEFT
                            && !surface.notification.is_agent_reload()
                            && let (Some(connection), Some(target)) = (
                                self.notification_dbus.clone(),
                                surface.notification.open_target.as_ref().and_then(|toast| {
                                    self.notification_history.toast_open_target(toast)
                                }),
                            )
                        {
                            let socket = self.hypr_socket.clone();
                            tokio::spawn(async move {
                                if !notifications::open_notification(&connection, &socket, target)
                                    .await
                                {
                                    debug!("toast no longer had an available Open target");
                                }
                            });
                        }
                        continue;
                    }
                    if self
                        .drawer_dismissals
                        .values()
                        .any(|surface| surface.matches(&id))
                    {
                        debug!("outside pointer press dismissed side drawer");
                        self.close_all_popups();
                        continue;
                    }
                    if let Some(offer) = self
                        .handoff
                        .offer
                        .as_ref()
                        .filter(|o| o.overlay.contains(&id))
                    {
                        if *button == BTN_LEFT {
                            if offer.overlay.approve_at(event.position) {
                                self.request_handoff_observation(Purpose::Approve);
                            } else {
                                self.stop_visible_handoff();
                            }
                        }
                        continue;
                    }
                    if self
                        .visible_handoff
                        .as_ref()
                        .is_some_and(|o| o.stop_surface(&id))
                    {
                        if *button == BTN_LEFT
                            && handoff_overlay::HandoffOverlay::stop_x(event.position.0)
                        {
                            self.stop_visible_handoff();
                            info!("Window handoff stopped by local pointer");
                        }
                        continue;
                    }
                    let mb = match *button {
                        BTN_LEFT => Some(MouseButton::Left),
                        BTN_RIGHT => Some(MouseButton::Right),
                        BTN_MIDDLE => Some(MouseButton::Middle),
                        other => {
                            debug!("POINTER Press unknown button={:#x}, ignoring", other);
                            None
                        }
                    };
                    if let Some(mb) = mb {
                        if let Some((output_name, panel_idx)) =
                            self.find_panel_for_surface(&event.surface)
                        {
                            let input = InputEvent::MousePress {
                                x: event.position.0 as f32,
                                y: event.position.1 as f32,
                                button: mb,
                            };
                            self.dispatch_panel_press(&output_name, panel_idx, input, qh);
                        } else if let Some((output_name, panel_idx)) =
                            self.find_popup_owner(&event.surface)
                        {
                            let (x, y) = (event.position.0 as f32, event.position.1 as f32);
                            let panel = &self.app.outputs[&output_name].panels[panel_idx];
                            let drawer_bounds = Rect::new(
                                0.,
                                0.,
                                panel.popup.width as f32,
                                panel.popup.height as f32,
                            );
                            if uses_sidebar(&panel.popup)
                                && !drawer_bounds.contains(Point::new(x, y))
                            {
                                // Hyprland can transiently send a click to a newly
                                // focused drawer with coordinates outside its
                                // surface. Recover the bar press if this is its
                                // own top bar; otherwise this is a dismissal.
                                let bar_x = if uses_left_sidebar(&panel.popup) {
                                    x
                                } else {
                                    x + panel.surface_width.saturating_sub(panel.popup.width) as f32
                                };
                                let bar_y = y + panel.surface_height as f32;
                                let bar = Rect::new(
                                    0.,
                                    0.,
                                    panel.surface_width as f32,
                                    panel.surface_height as f32,
                                );
                                if panel.edge == Edge::Top && bar.contains(Point::new(bar_x, bar_y))
                                {
                                    self.dispatch_panel_press(
                                        &output_name,
                                        panel_idx,
                                        InputEvent::MousePress {
                                            x: bar_x,
                                            y: bar_y,
                                            button: mb,
                                        },
                                        qh,
                                    );
                                } else {
                                    self.close_all_popups();
                                }
                            } else {
                                self.dispatch_popup_event(
                                    &output_name,
                                    panel_idx,
                                    InputEvent::MousePress { x, y, button: mb },
                                );
                            }
                        } else {
                            // This can only be another surface owned by this client;
                            // desktop/application clicks go via the dismissal cover.
                            self.close_all_popups();
                            warn!(
                                "POINTER Press: surface {:?} not matched to any panel",
                                event.surface.id()
                            );
                        }
                    }
                }

                PointerEventKind::Release { button, .. } => {
                    let mb = match *button {
                        BTN_LEFT => Some(MouseButton::Left),
                        BTN_RIGHT => Some(MouseButton::Right),
                        BTN_MIDDLE => Some(MouseButton::Middle),
                        _ => None,
                    };
                    if let Some(mb) = mb {
                        if let Some((output_name, panel_idx)) =
                            self.find_panel_for_surface(&event.surface)
                        {
                            let input = InputEvent::MouseRelease {
                                x: event.position.0 as f32,
                                y: event.position.1 as f32,
                                button: mb,
                            };
                            let output = self.app.outputs.get_mut(&output_name).unwrap();
                            let _ = output.panels[panel_idx].handle_input(input);
                        } else if let Some((output_name, panel_idx)) =
                            self.find_popup_owner(&event.surface)
                        {
                            let input = InputEvent::MouseRelease {
                                x: event.position.0 as f32,
                                y: event.position.1 as f32,
                                button: mb,
                            };
                            self.dispatch_popup_event(&output_name, panel_idx, input);
                        }
                    }
                }

                PointerEventKind::Axis {
                    horizontal,
                    vertical,
                    ..
                } => {
                    // SCTK already aggregates all axis protocol events in this
                    // pointer frame.  Prefer pixel deltas for touchpads, then
                    // high-resolution wheel units, then legacy discrete steps.
                    let axis_delta = |axis: &smithay_client_toolkit::seat::pointer::AxisScroll| {
                        if axis.absolute != 0.0 {
                            axis.absolute as f32
                        } else if axis.value120 != 0 {
                            axis.value120 as f32 / 120.0
                        } else {
                            axis.discrete as f32
                        }
                    };
                    let dx = axis_delta(horizontal);
                    let dy = axis_delta(vertical);
                    if dx == 0.0 && dy == 0.0 {
                        continue;
                    }
                    let input = InputEvent::Scroll { dx, dy };
                    if let Some((output_name, panel_idx)) =
                        self.find_panel_for_surface(&event.surface)
                    {
                        let result = {
                            let output = self.app.outputs.get_mut(&output_name).unwrap();
                            output.panels[panel_idx].handle_input(input)
                        };
                        self.handle_input_result(result, &output_name, panel_idx, qh);
                    } else if let Some((output_name, panel_idx)) =
                        self.find_popup_owner(&event.surface)
                    {
                        self.dispatch_popup_event(&output_name, panel_idx, input);
                    }
                }
            }
        }
    }
}

impl CompositorHandler for AppState {
    fn scale_factor_changed(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        surface: &wl_surface::WlSurface,
        new_factor: i32,
    ) {
        if let Some((output, idx)) = self.find_popup_owner(surface)
            && let Some(output) = self.app.outputs.get_mut(&output)
        {
            let panel = &mut output.panels[idx];
            panel.popup.set_buffer_scale(new_factor);
            panel.popup.frame(&panel.theme_ctx);
        } else if let Some((output, idx)) = self.find_panel_for_surface(surface)
            && let Some(output) = self.app.outputs.get_mut(&output)
        {
            output.panels[idx].set_buffer_scale(new_factor);
        } else if let Some((id, notification)) = self
            .notification_surfaces
            .iter_mut()
            .find(|(_, notification)| notification.layer_surface.wl_surface() == surface)
            && notification.buffer_scale != new_factor
        {
            notification.buffer_scale = new_factor;
            let id = *id;
            self.render_notification_surface(id);
        }
    }

    fn transform_changed(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _surface: &wl_surface::WlSurface,
        _new_transform: wl_output::Transform,
    ) {
    }

    fn frame(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _surface: &wl_surface::WlSurface,
        _time: u32,
    ) {
    }

    fn surface_enter(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _surface: &wl_surface::WlSurface,
        _output: &wl_output::WlOutput,
    ) {
    }

    fn surface_leave(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _surface: &wl_surface::WlSurface,
        _output: &wl_output::WlOutput,
    ) {
    }
}

impl OutputHandler for AppState {
    fn output_state(&mut self) -> &mut SctkOutputState {
        &mut self.output_state
    }

    fn new_output(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        output: wl_output::WlOutput,
    ) {
        if let Some(info) = self.output_state.info(&output)
            && let Some(name) = &info.name
        {
            debug!("Wayland output advertised: {}", name);
            self.wl_outputs.insert(name.clone(), output);
        }
    }

    fn update_output(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        output: wl_output::WlOutput,
    ) {
        // Update the name→WlOutput map when output properties change.
        if let Some(info) = self.output_state.info(&output)
            && let Some(name) = &info.name
        {
            self.wl_outputs.entry(name.clone()).or_insert(output);
        }
    }

    fn output_destroyed(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        output: wl_output::WlOutput,
    ) {
        self.stop_visible_handoff();
        self.wl_outputs.retain(|_, v| v != &output);
        self.close_all_popups();
    }
}

impl LayerShellHandler for AppState {
    fn closed(&mut self, _conn: &Connection, _qh: &QueueHandle<Self>, layer: &LayerSurface) {
        let surface_id = layer.wl_surface().id();
        info!("Layer surface closed ({:?})", surface_id);
        if self
            .drawer_dismissals
            .values()
            .any(|surface| surface.matches(&surface_id))
        {
            self.close_all_popups();
            return;
        }
        if self.handoff.pending_surface(&surface_id) {
            self.stop_visible_handoff();
            return;
        }
        if self
            .visible_handoff
            .as_ref()
            .is_some_and(|o| o.contains(&surface_id))
        {
            self.stop_visible_handoff();
            return;
        }

        if let Some(id) = self.notification_surfaces.iter().find_map(|(id, surface)| {
            (surface.layer_surface.wl_surface().id() == surface_id).then_some(*id)
        }) {
            self.notification_surfaces.remove(&id);
            return;
        }

        for output in self.app.outputs.values_mut() {
            // Check whether this is a panel surface being closed.
            let was_panel = output.panels.iter().any(|p| {
                p.layer_surface
                    .as_ref()
                    .is_some_and(|l| l.wl_surface().id() == surface_id)
            });
            if was_panel {
                output.panels.retain(|p| {
                    p.layer_surface
                        .as_ref()
                        .is_none_or(|l| l.wl_surface().id() != surface_id)
                });
                continue;
            }

            // Otherwise check whether it is a popup surface being closed by
            // the compositor (e.g. the user dismissed it externally).
            for panel in &mut output.panels {
                if panel.popup.surface_id() == Some(surface_id.clone()) {
                    info!(
                        "Popup surface closed by compositor for module {:?}",
                        panel.popup.active_module
                    );
                    panel.popup.close();
                    break;
                }
            }
        }
    }

    /// Called by SCTK **after** it has already sent `ack_configure`.
    ///
    /// Handles both panel surfaces and popup overlay surfaces. For panel
    /// surfaces: resize canvas if needed, mark dirty, render immediately.
    /// For popup surfaces: mark popup dirty and render the first frame.
    fn configure(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        layer: &LayerSurface,
        configure: LayerSurfaceConfigure,
        _serial: u32,
    ) {
        let surface_id = layer.wl_surface().id();
        debug!(
            "Layer configure event for surface {:?}, size {:?}",
            surface_id, configure.new_size
        );

        if let Some(cover) = self
            .drawer_dismissals
            .values_mut()
            .find(|surface| surface.matches(&surface_id))
        {
            if let Err(error) = cover.configure(&self.compositor_state, configure.new_size) {
                warn!(%error, "could not configure drawer dismissal; closing drawer");
                self.close_all_popups();
            }
            return;
        }

        if let Some(offer) = self
            .handoff
            .offer
            .as_mut()
            .filter(|o| o.overlay.contains(&surface_id))
        {
            if let Err(err) = offer.overlay.configured() {
                warn!(%err, "could not draw window handoff offer");
                self.stop_visible_handoff();
            }
            return;
        }
        if let Some(overlay) = self.visible_handoff.as_mut()
            && overlay.contains(&surface_id)
        {
            if let Err(error) = overlay.configured(&surface_id) {
                warn!(%error, "could not draw handoff indicator; stopping handoff");
                self.stop_visible_handoff();
            }
            return;
        }

        if let Some(id) = self.notification_surfaces.iter().find_map(|(id, surface)| {
            (surface.layer_surface.wl_surface().id() == surface_id).then_some(*id)
        }) {
            let (width, height) = configure.new_size;
            if let Some(surface) = self.notification_surfaces.get_mut(&id) {
                if width != 0 {
                    surface.width = width;
                }
                if height != 0 {
                    surface.height = height;
                }
                surface.configured = true;
            }
            self.render_notification_surface(id);
            return;
        }

        // Search for either a panel surface or a popup surface matching this id.
        let mut panel_target: Option<(String, usize)> = None;
        let mut popup_target: Option<(String, usize)> = None;
        'outer: for (name, output) in &self.app.outputs {
            for (i, panel) in output.panels.iter().enumerate() {
                if panel
                    .layer_surface
                    .as_ref()
                    .is_some_and(|l| l.wl_surface().id() == surface_id)
                {
                    panel_target = Some((name.clone(), i));
                    break 'outer;
                }
                if panel.popup.surface_id() == Some(surface_id.clone()) {
                    popup_target = Some((name.clone(), i));
                    break 'outer;
                }
            }
        }

        // ── Popup configure ───────────────────────────────────────────────────
        if let Some((output_name, panel_idx)) = popup_target {
            let (w, h) = configure.new_size;
            info!(
                "Popup configure {}x{} for panel {} on '{}'",
                w, h, panel_idx, output_name
            );
            let output = self.app.outputs.get_mut(&output_name).unwrap();
            let panel = &mut output.panels[panel_idx];

            // If the compositor assigned different dimensions than we requested,
            // update the popup canvas.
            if w != 0 && h != 0 {
                let pw = panel.popup.width;
                let ph = panel.popup.height;
                if w != pw || h != ph {
                    panel.popup.resize_logical(w, h);
                }
            }

            panel.popup.configured = true;
            panel.popup.dirty = true;
            // Borrow panel.theme_ctx and panel.popup separately (different fields).
            panel.popup.frame(&panel.theme_ctx);
            return;
        }

        // ── Panel configure ───────────────────────────────────────────────────
        let Some((output_name, panel_idx)) = panel_target else {
            warn!("Configure for UNMATCHED surface {:?}", surface_id);
            return;
        };

        let output = self.app.outputs.get_mut(&output_name).unwrap();
        let display = output.display_geometry.clone();
        let panel = &mut output.panels[panel_idx];

        // Compositor may send (0, 0) meaning "you choose".  Fall back to the
        // panel's desired dimensions.
        let (w, h) = configure.new_size;
        let w = if w == 0 { panel.surface_width } else { w };
        let h = if h == 0 { panel.surface_height } else { h };

        info!("Configure: {}x{}", w, h);

        if w != panel.surface_width || h != panel.surface_height {
            panel.resize_logical(w, h);
        }

        panel.dirty = true;
        panel.surface_configured = true;
        debug!("Rendering panel on configure");
        panel.frame(&display);
    }
}

impl ShmHandler for AppState {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

impl ProvidesRegistryState for AppState {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry_state
    }

    registry_handlers![SctkOutputState, SeatState];
}

delegate_compositor!(AppState);
delegate_output!(AppState);
delegate_layer!(AppState);
delegate_shm!(AppState);
delegate_seat!(AppState);
delegate_pointer!(AppState);
delegate_keyboard!(AppState);
delegate_registry!(AppState);

// ── CLI ───────────────────────────────────────────────────────────────────────

#[derive(Clone, Copy, clap::ValueEnum)]
enum ExportPalette {
    VexaMidnight,
}

#[derive(Parser)]
#[command(name = "hyprdeck", version)]
struct Cli {
    /// Invoke a trusted same-user drawer shortcut on the running panel.
    #[arg(long, value_enum, conflicts_with_all = ["print_config_schema", "validate_config", "window_control", "agent_reload"])]
    drawer: Option<DrawerCommand>,

    /// Export a named palette for an optional consumer as a versioned TOML document.
    #[arg(long, value_enum, exclusive = true)]
    export_palette: Option<ExportPalette>,

    /// Print the versioned built-in module configuration schema as JSON and exit.
    #[arg(long)]
    print_config_schema: bool,

    /// Validate a HyprDeck TOML file, print JSON diagnostics, and exit.
    #[arg(long, value_name = "PATH")]
    validate_config: Option<std::path::PathBuf>,

    /// Ask for local permission to use the focused native window; retain this
    /// one connection to send bounded JSON lines on stdin after approval.
    #[arg(long, value_enum, conflicts_with_all = ["print_config_schema", "validate_config"])]
    window_control: Option<handoff_protocol::Scope>,

    /// Refresh HyprDeck and show an orange local receipt, or show it on
    /// startup when launching a replacement after the old panel exits.
    #[arg(long, conflicts_with_all = ["print_config_schema", "validate_config", "window_control"])]
    agent_reload: bool,

    /// Agent name to display in the local reload receipt (optional).
    #[arg(long, requires = "agent_reload", value_name = "NAME")]
    agent: Option<String>,

    /// Short human-readable reload reason (optional).
    #[arg(long, requires = "agent_reload", value_name = "REASON")]
    reason: Option<String>,

    /// Build or configuration revision (optional).
    #[arg(long, requires = "agent_reload", value_name = "REVISION")]
    revision: Option<String>,
}

fn resolve_config_theme(mut config: hyprdeck_core::Config) -> hyprdeck_core::Config {
    let id = hyprdeck_themes::resolve_theme_id(&config.theme);
    if id != config.theme {
        info!("theme {} is retained as an alias for {id}", config.theme);
        config.theme = id.to_owned();
    }
    config
}

fn editor_config_schema() -> hyprdeck_core::ConfigSchema {
    let themes = hyprdeck_themes::available_theme_ids()
        .into_iter()
        .filter_map(|id| {
            let theme = match hyprdeck_themes::load_theme(&id) {
                Ok(theme) => theme,
                Err(error) => {
                    warn!("omitting theme {id} from editor choices: {error}");
                    return None;
                }
            };
            let mut modules = Vec::new();
            for module in theme.panels.iter().flat_map(|panel| {
                panel
                    .modules_start
                    .iter()
                    .chain(&panel.modules_center)
                    .chain(&panel.modules_end)
            }) {
                if !modules.contains(module) {
                    modules.push(module.clone());
                }
            }
            // HyprCube filters module fields to the selected theme. SpaceTime
            // is opened by these widgets rather than occupying its own slot,
            // but its shared card settings still belong in the same editor.
            if id == "vexa"
                && !modules.iter().any(|module| module == "time_details")
                && modules.iter().any(|module| {
                    matches!(module.as_str(), "clock" | "calendar" | "lunar" | "weather")
                })
            {
                modules.push("time_details".into());
            }
            Some(hyprdeck_core::ThemeMetadata {
                id,
                name: theme.name,
                description: theme.description,
                modules,
            })
        })
        .collect();
    hyprdeck_modules::builtin_config_schema().with_themes(themes)
}

// ── Main ──────────────────────────────────────────────────────────────────────

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    // ── 0. Parse CLI (handles --version / -V and exits early) ────────────────
    let cli = Cli::parse();
    if let Some(ExportPalette::VexaMidnight) = cli.export_palette {
        let config_path = hyprdeck_core::default_config_path()?;
        let config = hyprdeck_core::Config::load_or_default(&config_path)?;
        if let Some(colors) = hyprdeck_themes::vexa_midnight(&config.theme) {
            println!("version = 1\nid = \"vexa-midnight\"\ncolors = {colors:?}");
        }
        return Ok(());
    }
    if let Some(command) = cli.drawer {
        InstanceControl::request_drawer(command).await?;
        return Ok(());
    }
    if let Some(scope) = cli.window_control {
        let stream = InstanceControl::request_window_offer(scope).await?;
        handoff_protocol::run_cli(stream).await?;
        return Ok(());
    }
    if cli.print_config_schema {
        println!("{}", serde_json::to_string_pretty(&editor_config_schema())?);
        return Ok(());
    }
    if let Some(path) = cli.validate_config {
        let config = resolve_config_theme(hyprdeck_core::Config::load(&path)?);
        let diagnostics = config.validate_with_schema(&editor_config_schema());
        println!("{}", serde_json::to_string_pretty(&diagnostics)?);
        if diagnostics
            .iter()
            .any(hyprdeck_core::ConfigDiagnostic::is_error)
        {
            return Err(hyprdeck_core::ConfigError::Validation(diagnostics).into());
        }
        return Ok(());
    }

    // ── 1. Initialize logging ─────────────────────────────
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| {
                tracing_subscriber::EnvFilter::new("hyprdeck=info,hyprdeck_core=info")
            }),
        )
        .init();

    info!("HyprDeck starting");

    let metadata = if cli.agent_reload {
        Some(
            AgentReload {
                agent: cli.agent,
                reason: cli.reason,
                revision: cli.revision,
            }
            .validate()?,
        )
    } else {
        None
    };
    let instance_control = match InstanceControl::claim_default(metadata.as_ref()).await? {
        InstanceClaim::Primary(control) => control,
        InstanceClaim::RefreshedExisting => {
            info!("existing HyprDeck instance refreshed; exiting duplicate");
            return Ok(());
        }
    };

    // ── 2. Load config ────────────────────────────────────
    let config_path = hyprdeck_core::default_config_path()?;
    info!("Loading config from {:?}", config_path);
    let config = resolve_config_theme(hyprdeck_core::Config::load_or_default(&config_path)?);
    info!("Theme: {}", config.theme);

    // The service is opt-in so HyprDeck never unexpectedly races an existing
    // notification daemon for the well-known D-Bus name.
    let (notification_tx, mut notification_rx) = mpsc::unbounded_channel();
    let notification_dbus = if config.notifications.enabled {
        match notifications::start_notification_service(notification_tx).await {
            Ok(connection) => {
                info!("Serving org.freedesktop.Notifications");
                Some(connection)
            }
            Err(error) => {
                warn!(
                    ?error,
                    "could not claim org.freedesktop.Notifications; notifications disabled"
                );
                None
            }
        }
    } else {
        info!("Desktop notification daemon disabled by configuration");
        None
    };
    let notification_service_active = notification_dbus.is_some();

    // ── 3. Resolve theme ──────────────────────────────────
    let theme_def = hyprdeck_themes::load_theme(&config.theme)?;
    info!(
        "Loaded theme '{}' with {} panel(s)",
        theme_def.name,
        theme_def.panels.len(),
    );

    // ── 4. Connect to Hyprland IPC ────────────────────────
    let ipc = HyprIpc::connect().await?;
    let hypr_state = ipc.state();
    let mut hypr_rx = ipc.subscribe();
    let hypr_socket = ipc.command().socket_path().to_path_buf();
    info!("Connected to Hyprland IPC");

    if let Ok(Ok(data)) = tokio::time::timeout(
        Duration::from_millis(350),
        ipc.command().request("j/version"),
    )
    .await
        && let Ok(version) = serde_json::from_str::<serde_json::Value>(&data)
        && version
            .get("tag")
            .and_then(|v| v.as_str())
            .is_some_and(hyprdeck_modules::window_preview::can_capture)
    {
        hyprdeck_modules::window_preview::enable(hypr_socket.clone());
    }

    // ── 5. Build App state (no outputs yet) ───────────────
    let app = App::new(config, theme_def, hyprdeck_modules::create_module);

    // ── 6. Connect to Wayland and set up SCTK ────────────
    let conn = Connection::connect_to_env().expect("Could not connect to Wayland display");
    info!("Connected to Wayland display");

    let (globals, mut event_queue): (_, EventQueue<AppState>) = registry_queue_init(&conn)?;
    let qh = event_queue.handle();

    let compositor_state = CompositorState::bind(&globals, &qh)?;
    let output_state = SctkOutputState::new(&globals, &qh);
    let shm = Shm::bind(&globals, &qh)?;
    let layer_shell = LayerShell::bind(&globals, &qh)?;
    let viewporter = globals.bind(&qh, 1..=1, ()).ok();
    if viewporter.is_none() {
        warn!("compositor does not support external side-drawer click dismissal");
    }
    let registry_state = RegistryState::new(&globals);
    let seat_state = SeatState::new(&globals, &qh);

    let (notification_history, mut notification_history_writer) = notification_store::load();
    let (handoff_tx, mut handoff_rx) = mpsc::channel(4);
    let mut app_state = AppState {
        app,
        registry_state,
        compositor_state,
        output_state,
        shm,
        layer_shell,
        seat_state,
        wl_outputs: HashMap::new(),
        pointer: None,
        keyboard: None,
        keyboard_focus_surface: None,
        modifiers: 0,
        workspace_gesture: None,
        switch_finished: None,
        hypr_socket,
        notification_center: NotificationCenter::with_history(notification_history.clone()),
        notification_history,
        notification_dbus,
        notification_surfaces: HashMap::new(),
        notification_output: None,
        popup_close: PopupCloseTracker::default(),
        viewporter,
        drawer_dismissals: HashMap::new(),
        visible_handoff: None,
        handoff: handoff_session::Controller::default(),
        handoff_tx,
    };

    // Initial roundtrip: enumerates Wayland outputs (populates wl_outputs).
    event_queue.roundtrip(&mut app_state)?;

    // ── 7. Add outputs and create Wayland surfaces ────────
    {
        let state = hypr_state.read().await;
        app_state.reconcile_output_topology(&state, &qh);
    }
    debug!("Flushed Wayland connection");
    event_queue.flush()?;

    // Second roundtrip: compositor processes surface creation and sends
    // configure events; LayerShellHandler::configure renders the first frame.
    event_queue.roundtrip(&mut app_state)?;
    // Flush the buffer-attach and commit requests produced during configure.
    event_queue.flush()?;

    // ── 8. Initial module update ──────────────────────────
    {
        let now = chrono::Local::now();
        let state = hypr_state.read().await;
        app_state.app.tick_modules(now, &state);
    }
    // Render any panels dirtied by the module tick.
    app_state.app.render_dirty();
    event_queue.flush()?;

    // ── 9. Signal handling ────────────────────────────────
    let mut sigterm = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    let mut sigint = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt())?;

    // ── 10. Async Wayland fd ──────────────────────────────
    //
    // Retain the Connection borrow until Tokio deregisters the descriptor.
    // The wrapper exposes readiness only; it never closes or replaces the fd.
    let wayland_async_fd = BorrowedAsyncFd::new(conn.as_fd())?;

    // ── 11. Main event loop ───────────────────────────────
    //
    // Four concurrent event sources:
    //   a) Wayland compositor events (configure, close, frame callbacks)
    //   b) Hyprland IPC events (workspace changes, window focus, hotplug)
    //   c) Module update tick (250 ms — safety net for polling modules such as
    //      clock, weather, network; IPC events trigger an immediate update too)
    //   d) Animation frame (16 ms / 60 fps, only while animating)

    let mut tick_interval = tokio::time::interval(Duration::from_millis(250));
    tick_interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

    let mut frame_interval = tokio::time::interval(Duration::from_millis(16));
    frame_interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    let mut popup_close_interval = tokio::time::interval(Duration::from_millis(50));
    popup_close_interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    let mut last_frame_time = tokio::time::Instant::now();
    let mut animating = app_state.app.is_animating();

    // Publish only after committed Wayland panel surfaces have configured.
    let mut pending_agent_reload =
        metadata.map(|metadata| (metadata, None, Instant::now() + AGENT_RELOAD_TIMEOUT));

    let (control_tx, mut control_rx) = mpsc::channel(4);
    // Keep request parsing independent of Wayland and Stop; an incomplete
    // local socket request must never stall the compositor event loop.
    let control_reader = tokio::spawn(async move {
        loop {
            let request = instance_control.receive_request().await;
            if control_tx.send(request).await.is_err() {
                break;
            }
        }
    });
    info!("Entering main event loop");

    loop {
        tokio::select! {
            // Signal handling
            _ = sigterm.recv() => {
                info!("Received SIGTERM, shutting down");
                app_state.app.shutdown = true;
            }
            _ = sigint.recv() => {
                info!("Received SIGINT, shutting down");
                app_state.app.shutdown = true;
            }

            Some(request) = control_rx.recv() => {
                match request {
                    Ok(InstanceRequest::Refresh) => {
                        let state = hypr_state.read().await;
                        if let Err(error) = app_state.reload_bar(&config_path, &state, &qh) {
                            warn!(?error, "could not refresh HyprDeck configuration");
                        }
                    }
                    Ok(InstanceRequest::AgentRefresh(metadata, reply)) => {
                        if pending_agent_reload.is_some() {
                            warn!("ignored agent reload while an earlier reload is pending");
                        } else {
                            let state = hypr_state.read().await;
                            match app_state.reload_bar(&config_path, &state, &qh) {
                                Ok(()) => pending_agent_reload = Some((
                                    metadata, Some(reply), Instant::now() + AGENT_RELOAD_TIMEOUT
                                )),
                                Err(error) => warn!(?error, "could not refresh HyprDeck configuration"),
                            }
                        }
                    }
                    Ok(InstanceRequest::Drawer(command)) => {
                        let monitor = hypr_state.read().await.focused_monitor.clone();
                        app_state.drawer_shortcut(command, &monitor, &qh);
                    }
                    Ok(InstanceRequest::OfferWindow(conn)) => app_state.request_semantic_window(conn),
                    Ok(InstanceRequest::Unknown) => warn!("ignored unknown HyprDeck control command"),
                    Err(error) => warn!(?error, "HyprDeck control socket failed"),
                }
            }

            Some(message) = handoff_rx.recv() => app_state.receive_handoff(message, &qh),

            command = notification_rx.recv(), if notification_service_active => {
                if let Some(command) = command {
                    let toasts_changed = app_state.process_notification(command);
                    let state = hypr_state.read().await;
                    app_state.app.tick_modules(chrono::Local::now(), &state);
                    if toasts_changed {
                        app_state.sync_notification_surfaces(&state, &qh, true);
                    }
                }
            }

            // Wayland compositor events
            result = wayland_async_fd.readable() => {
                let mut guard = result?;
                guard.clear_ready();

                // Read incoming bytes from the Wayland socket.
                // Errors here (including WouldBlock) are tolerated; any real
                // protocol error will surface through dispatch_pending below.
                if let Some(read_guard) = event_queue.prepare_read() {
                    let _ = read_guard.read();
                }
                event_queue.dispatch_pending(&mut app_state)?;
                trace!("Dispatched Wayland events");
            }

            // Hyprland IPC events
            event = hypr_rx.recv() => {
                match event {
                    Ok(ev) => {
                        trace!("Hyprland event: {:?}", ev);
                        if app_state.handoff.lost_focus(&ev) {
                            app_state.stop_visible_handoff();
                        }

                        // HyprState was already updated by the socket reader task
                        // (state update happens before broadcast). Run an immediate
                        // module tick so panels reflect the change without waiting
                        // for the periodic fallback interval.
                        {
                            let now = chrono::Local::now();
                            let state = hypr_state.read().await;
                            let topology_changed =
                                app_state.reconcile_output_topology(&state, &qh);
                            app_state.notification_history.reconcile_open_windows(&state.windows);
                            app_state.app.tick_modules(now, &state);
                            app_state.sync_notification_surfaces(
                                &state,
                                &qh,
                                topology_changed,
                            );
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => {
                        warn!("Hyprland event receiver lagged by {} events", n);
                        app_state.stop_visible_handoff();
                        // Mark all panels dirty so they re-read current state on
                        // the next tick rather than rendering stale content.
                        for output in app_state.app.outputs.values_mut() {
                            for panel in &mut output.panels {
                                panel.dirty = true;
                            }
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                        error!("Hyprland IPC channel closed");
                        app_state.app.shutdown = true;
                    }
                }
            }

            // Module update tick (250 ms fallback)
            _ = tick_interval.tick() => {
                let now = chrono::Local::now();
                let state = hypr_state.read().await;
                let topology_changed = app_state.reconcile_output_topology(&state, &qh);
                app_state.notification_history.reconcile_open_windows(&state.windows);
                app_state.app.tick_modules(now, &state);
                if app_state.expire_notifications() || topology_changed {
                    app_state.sync_notification_surfaces(&state, &qh, true);
                } else {
                    app_state.sync_notification_surfaces(&state, &qh, false);
                }
            }

            _ = popup_close_interval.tick() => {
                app_state.close_expired_popups();
                app_state.tick_hover_preview(&qh);
                app_state.tick_handoff();
            }

            // Animation frame (16 ms, only while animating)
            _ = frame_interval.tick(), if animating => {
                let now = tokio::time::Instant::now();
                let dt = (now - last_frame_time).as_secs_f32();
                last_frame_time = now;
                trace!("Animation frame dt={:.4}s", dt);
                app_state.app.tick_animations(dt);
            }
        }

        if app_state
            .visible_handoff
            .as_mut()
            .is_some_and(|overlay| overlay.expired())
        {
            app_state.stop_visible_handoff();
        }
        if app_state.notification_center.close_dismissed_toasts() {
            let state = hypr_state.read().await;
            app_state.sync_notification_surfaces(&state, &qh, true);
        }
        if let Some(writer) = &mut notification_history_writer {
            writer.update(&app_state.notification_history);
        }

        // After any event, reconcile the covering surfaces with the actual
        // drawer lifetime, then render dirty panels and flush submissions.
        app_state.sync_drawer_dismissals(&qh);
        app_state.app.render_dirty();
        event_queue.flush()?;

        if let Some((_, _, deadline)) = &pending_agent_reload {
            if app_state.app.shutdown || Instant::now() >= *deadline {
                pending_agent_reload.take();
                warn!("agent reload did not finish configuring panel surfaces");
            } else if app_state.panels_ready()
                && let Some((metadata, reply, _)) = pending_agent_reload.take()
            {
                let state = hypr_state.read().await;
                app_state.announce_agent_reload(&metadata, &state, &qh);
                event_queue.flush()?;
                if let Some(reply) = reply {
                    tokio::spawn(acknowledge_agent_reload(reply));
                }
            }
        }

        // Update animating flag.
        animating = app_state.app.is_animating();
        if !animating {
            last_frame_time = tokio::time::Instant::now();
        }

        if app_state.app.shutdown {
            break;
        }
    }

    app_state.stop_visible_handoff();
    control_reader.abort();
    let _ = control_reader.await;
    if let Some(writer) = notification_history_writer {
        writer.finish().await;
    }
    info!("HyprDeck shutting down");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn modifiers(shift: bool, ctrl: bool, alt: bool, logo: bool) -> Modifiers {
        Modifiers {
            shift,
            ctrl,
            alt,
            logo,
            ..Modifiers::default()
        }
    }

    #[test]
    fn pack_modifiers_maps_each_flag() {
        assert_eq!(
            pack_modifiers(&modifiers(true, false, false, false)),
            keymod::SHIFT
        );
        assert_eq!(
            pack_modifiers(&modifiers(false, true, false, false)),
            keymod::CTRL
        );
        assert_eq!(
            pack_modifiers(&modifiers(false, false, true, false)),
            keymod::ALT
        );
        assert_eq!(
            pack_modifiers(&modifiers(false, false, false, true)),
            keymod::LOGO
        );
        assert_eq!(pack_modifiers(&modifiers(false, false, false, false)), 0);
        assert_eq!(
            pack_modifiers(&modifiers(true, true, true, true)),
            keymod::SHIFT | keymod::CTRL | keymod::ALT | keymod::LOGO
        );
    }

    #[test]
    fn pack_modifiers_ignores_lock_states() {
        let m = Modifiers {
            caps_lock: true,
            num_lock: true,
            ..Modifiers::default()
        };
        assert_eq!(pack_modifiers(&m), 0);
    }

    #[test]
    fn popup_placement_is_logical_and_output_local() {
        for origin in [0., 1920.] {
            let desktop_center = origin + 1890.;
            let local = popup_axis_offset(desktop_center - origin, 1920, 640);
            assert_eq!(local, 1276.);
            assert_eq!(origin + local + 640., origin + 1920. - 4.);
            assert_eq!(popup_axis_offset(2., 1920, 640), 4.);
        }
    }

    #[test]
    fn popup_close_grace_can_be_cancelled_by_reentry() {
        let start = Instant::now();
        let mut tracker = PopupCloseTracker::default();
        tracker.schedule("DP-1", 2, start);
        assert!(
            tracker
                .take_expired(start + POPUP_LEAVE_GRACE - Duration::from_millis(1))
                .is_empty()
        );

        tracker.cancel("DP-1", 2);
        assert!(tracker.take_expired(start + POPUP_LEAVE_GRACE).is_empty());
    }

    #[test]
    fn popup_close_grace_expires_for_pointer_exit() {
        let start = Instant::now();
        let mut tracker = PopupCloseTracker::default();
        tracker.schedule("DP-1", 2, start);
        assert_eq!(
            tracker.take_expired(start + POPUP_LEAVE_GRACE),
            vec![("DP-1".to_owned(), 2)]
        );
    }
}

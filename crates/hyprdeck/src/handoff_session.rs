//! Local native-window handoff. Only the local seat approves the exact target.
use std::time::{Duration, Instant};

use hyprdeck_core::{
    Rect,
    handoff_grant::{CurrentWindow, PendingLocalGrant, observe_selectable_window},
    ipc::{CommandClient, HyprEvent},
};
use tokio::sync::mpsc;
use tracing::{info, warn};
use wayland_client::{QueueHandle, backend::ObjectId};

use crate::{
    AppState,
    handoff_overlay::{HandoffOverlay, OfferOverlay},
    handoff_protocol::{self, RequestConnection, SemanticSession},
};

#[derive(Clone, Copy, Debug)]
pub(crate) enum Purpose {
    Offer,
    Approve,
    Observe,
}

pub(crate) struct Message {
    generation: u64,
    purpose: Purpose,
    result: Result<Sample, String>,
}

#[derive(serde::Deserialize)]
struct Monitor {
    id: i32,
    name: String,
    x: i32,
    y: i32,
    width: u32,
    height: u32,
    scale: f64,
    transform: i32,
}

pub(crate) struct Sample {
    pub(crate) window: CurrentWindow,
    pub(crate) output_name: String,
    pub(crate) output: Rect,
    pub(crate) scale: i32,
}

impl Sample {
    fn same_target(&self, other: &Self) -> bool {
        self.window.target() == other.window.target()
            && self.window.workspace() == other.window.workspace()
            && self.window.app_id == other.window.app_id
            && self.window.executable == other.window.executable
            && self.output_name == other.output_name
            && self.scale == other.scale
            && same_rect(self.output, other.output)
    }
}

pub(crate) fn same_rect(a: Rect, b: Rect) -> bool {
    (a.x, a.y, a.width, a.height) == (b.x, b.y, b.width, b.height)
}

pub(crate) struct Offer {
    pub(crate) overlay: OfferOverlay,
    initial: Sample,
    grant: PendingLocalGrant,
    expires: Instant,
}

#[derive(Default)]
pub(crate) struct Controller {
    pub(crate) offer: Option<Offer>,
    pub(crate) active: Option<Sample>,
    generation: u64,
    inflight: bool,
    requester: Option<RequestConnection>,
}

impl Controller {
    pub(crate) fn close(&mut self) {
        self.offer.take();
        self.active.take();
        self.requester.take();
        self.generation = self.generation.wrapping_add(1);
        self.inflight = false;
    }

    pub(crate) fn pending_surface(&self, id: &ObjectId) -> bool {
        self.offer.as_ref().is_some_and(|o| o.overlay.contains(id))
    }

    pub(crate) fn lost_focus(&self, event: &HyprEvent) -> bool {
        let target = self
            .active
            .as_ref()
            .or_else(|| self.offer.as_ref().map(|o| &o.initial));
        let Some(target) = target else {
            return false;
        };
        let address = target.window.target().surface.get();
        let matches =
            |raw: &str| u64::from_str_radix(raw.trim_start_matches("0x"), 16) == Ok(address);
        match event {
            HyprEvent::ActiveWindowV2 { address } => !matches(address),
            HyprEvent::WindowClosed { address } | HyprEvent::WindowMoved { address, .. } => {
                matches(address)
            }
            HyprEvent::WorkspaceChanged { .. }
            | HyprEvent::ActiveMonitor { .. }
            | HyprEvent::MonitorRemoved { .. } => true,
            _ => false,
        }
    }

    pub(crate) fn schedule(
        &mut self,
        purpose: Purpose,
        socket: std::path::PathBuf,
        tx: mpsc::Sender<Message>,
    ) {
        match purpose {
            Purpose::Offer
                if self.requester.is_none() || self.offer.is_some() || self.active.is_some() =>
            {
                return;
            }
            Purpose::Approve if self.offer.is_none() => return,
            Purpose::Observe if self.active.is_none() => return,
            _ => {}
        }
        if self.inflight {
            if matches!(purpose, Purpose::Observe | Purpose::Offer) {
                return;
            }
            // A real local click supersedes an observation still finishing.
            self.generation = self.generation.wrapping_add(1);
        }
        let generation = self.generation;
        self.inflight = true;
        tokio::spawn(async move {
            let result = tokio::time::timeout(Duration::from_millis(500), observe(socket))
                .await
                .unwrap_or_else(|_| Err("compositor observation timed out".into()));
            let _ = tx
                .send(Message {
                    generation,
                    purpose,
                    result,
                })
                .await;
        });
    }
}

async fn observe(socket: std::path::PathBuf) -> Result<Sample, String> {
    let client = CommandClient::new(socket);
    let json = client
        .request("j/monitors")
        .await
        .map_err(|e| e.to_string())?;
    let monitors: Vec<Monitor> = serde_json::from_str(&json).map_err(|e| e.to_string())?;
    let window = observe_selectable_window()
        .await
        .map_err(|e| e.to_string())?;
    let m = monitors
        .into_iter()
        .find(|m| Some(m.id) == window.monitor_id)
        .ok_or("designated monitor disappeared")?;
    if m.transform != 0
        || !m.scale.is_finite()
        || m.scale.fract() != 0.0
        || !(1.0..=4.0).contains(&m.scale)
        || m.width % (m.scale as u32) != 0
        || m.height % (m.scale as u32) != 0
    {
        return Err("visible preview requires a non-rotated integer-scale output".into());
    }
    let output = Rect::new(
        m.x as f32,
        m.y as f32,
        m.width as f32 / m.scale as f32,
        m.height as f32 / m.scale as f32,
    );
    if output.width < 640.0 || output.height < 168.0 {
        return Err("output cannot display the full consent and Stop controls".into());
    }
    let b = window.bounds;
    if b.x < output.x
        || b.y < output.y
        || b.x + b.width > output.x + output.width
        || b.y + b.height > output.y + output.height
    {
        return Err("selected window crosses the output boundary".into());
    }
    Ok(Sample {
        window,
        output_name: m.name,
        output,
        scale: m.scale as i32,
    })
}

impl AppState {
    pub(crate) fn request_semantic_window(&mut self, conn: RequestConnection) {
        if self.handoff.offer.is_some()
            || self.handoff.active.is_some()
            || self.handoff.inflight
            || !conn.still_waiting()
        {
            return;
        }
        self.handoff.requester = Some(conn);
        self.request_handoff_observation(Purpose::Offer);
    }

    pub(crate) fn request_handoff_observation(&mut self, purpose: Purpose) {
        self.handoff
            .schedule(purpose, self.hypr_socket.clone(), self.handoff_tx.clone());
    }

    pub(crate) fn tick_handoff(&mut self) {
        if self
            .handoff
            .offer
            .as_ref()
            .is_some_and(|o| Instant::now() >= o.expires)
            || self
                .handoff
                .requester
                .as_ref()
                .is_some_and(|req| !req.still_waiting())
        {
            self.stop_visible_handoff();
        }
        self.request_handoff_observation(Purpose::Observe);
    }

    pub(crate) fn receive_handoff(
        &mut self,
        Message {
            generation,
            purpose,
            result,
        }: Message,
        qh: &QueueHandle<Self>,
    ) {
        if self.handoff.generation != generation || !self.handoff.inflight {
            return;
        }
        self.handoff.inflight = false;
        let fresh = match result {
            Ok(fresh) => fresh,
            Err(reason) => {
                if matches!(purpose, Purpose::Offer | Purpose::Approve) {
                    warn!(%reason, "Window handoff refused");
                }
                self.stop_visible_handoff();
                return;
            }
        };
        let now = Instant::now();
        match purpose {
            Purpose::Offer => {
                let Some(conn) = self
                    .handoff
                    .requester
                    .as_ref()
                    .filter(|req| req.still_waiting())
                else {
                    self.stop_visible_handoff();
                    return;
                };
                match OfferOverlay::new(
                    self,
                    qh,
                    &fresh.output_name,
                    fresh.scale,
                    conn.scope,
                    fresh.window.app_id.clone(),
                ) {
                    Ok(overlay) => {
                        self.handoff.offer = Some(Offer {
                            overlay,
                            grant: PendingLocalGrant::new(&fresh.window, now),
                            initial: fresh,
                            expires: now + Duration::from_secs(20),
                        });
                        info!("Window handoff awaiting a local Allow click");
                    }
                    Err(err) => {
                        warn!(%err, "could not display window handoff offer");
                        self.stop_visible_handoff();
                    }
                }
            }
            Purpose::Approve => {
                let Some(offer) = self.handoff.offer.take() else {
                    return;
                };
                if !offer.initial.same_target(&fresh)
                    || offer.grant.approve_click(&fresh.window, now).is_err()
                {
                    self.stop_visible_handoff();
                    return;
                }
                let Some(conn) = self.handoff.requester.take() else {
                    self.stop_visible_handoff();
                    return;
                };
                let Some(command) =
                    handoff_protocol::adapter(&fresh.window, &self.hypr_socket, conn.scope)
                else {
                    self.stop_visible_handoff();
                    return;
                };
                let backend = match SemanticSession::new(&fresh.window, conn, command, now) {
                    Ok(session) => session,
                    Err(err) => {
                        warn!(%err, "could not open local window handoff");
                        self.stop_visible_handoff();
                        return;
                    }
                };
                match HandoffOverlay::new(
                    self,
                    qh,
                    backend,
                    &fresh.output_name,
                    fresh.output,
                    Some(fresh.window.bounds),
                    fresh.scale,
                ) {
                    Ok(overlay) => {
                        self.visible_handoff = Some(overlay);
                        self.app.set_handoff_workspace(Some((
                            &fresh.output_name,
                            fresh.window.workspace(),
                        )));
                        self.handoff.active = Some(fresh);
                        info!("Window handoff granted by local pointer");
                    }
                    Err(err) => {
                        warn!(%err, "could not display active handoff");
                        self.stop_visible_handoff();
                    }
                }
            }
            Purpose::Observe => {
                if !self
                    .handoff
                    .active
                    .as_ref()
                    .is_some_and(|old| old.same_target(&fresh))
                {
                    self.stop_visible_handoff();
                    return;
                }
                let Some(overlay) = self.visible_handoff.as_mut() else {
                    self.stop_visible_handoff();
                    return;
                };
                if overlay.expired()
                    || overlay.update_bounds(fresh.window.bounds).is_err()
                    || overlay.reconcile(now, &fresh.window).is_err()
                {
                    self.stop_visible_handoff();
                    return;
                }
                self.app
                    .set_handoff_workspace(Some((&fresh.output_name, fresh.window.workspace())));
                self.handoff.active = Some(fresh);
            }
        }
    }
}

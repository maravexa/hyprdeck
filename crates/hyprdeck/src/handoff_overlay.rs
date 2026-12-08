//! Compositor overlay surfaces for visible handoffs. This owns no input writer.
use std::time::Instant;

use hyprdeck_core::{
    Canvas, Rect,
    handoff::{HandoffId, TargetObservation},
    handoff_broker::{BrokerError, InvokeHandle, LocalHandoffBroker},
    handoff_visual::{ORANGE, PointerCue, draw_target},
};
use smithay_client_toolkit::{
    compositor::Region,
    shell::{
        WaylandSurface,
        wlr_layer::{Anchor, KeyboardInteractivity, Layer, LayerSurface},
    },
    shm::slot::SlotPool,
};
use wayland_client::{Proxy, QueueHandle, backend::ObjectId, protocol::wl_shm};

use crate::{AppState, handoff_session::same_rect};

pub(crate) struct HandoffOverlay {
    pub(crate) broker: LocalHandoffBroker,
    id: HandoffId,
    stop: Overlay,
    target: Option<Overlay>,
    output: Rect,
    bounds: Option<Rect>,
    scale: i32,
    invoked: bool,
    confirmed: bool,
}

struct Overlay {
    layer: LayerSurface,
    pool: SlotPool,
    canvas: Canvas,
    configured: bool,
}

impl Overlay {
    fn new(
        app: &AppState,
        qh: &QueueHandle<AppState>,
        output: &wayland_client::protocol::wl_output::WlOutput,
        size: (u32, u32),
        scale: i32,
        namespace: &str,
        decoration: bool,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let surface = app.compositor_state.create_surface(qh);
        let layer = app.layer_shell.create_layer_surface(
            qh,
            surface,
            Layer::Overlay,
            Some(namespace),
            Some(output),
        );
        if decoration {
            let empty = Region::new(&app.compositor_state)?;
            layer.wl_surface().set_input_region(Some(empty.wl_region()));
            layer.set_anchor(Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT);
        } else {
            layer.set_anchor(Anchor::BOTTOM | Anchor::RIGHT);
            layer.set_margin(0, 14, 52, 0);
        }
        layer.set_size(size.0, size.1);
        layer.set_exclusive_zone(-1);
        layer.set_keyboard_interactivity(KeyboardInteractivity::None);
        layer.commit();
        let (w, h) = (size.0 * scale as u32, size.1 * scale as u32);
        Ok(Self {
            layer,
            pool: SlotPool::new((w as usize * h as usize * 4).max(4096), &app.shm)?,
            canvas: Canvas::new(w, h),
            configured: false,
        })
    }

    fn buttons(
        &mut self,
        scale: i32,
        labels: (&str, &str),
    ) -> Result<(), Box<dyn std::error::Error>> {
        let w = self.canvas.width() as f32;
        let h = self.canvas.height() as f32;
        let mid = w * 0.5;
        let left = Rect::new(0.0, 0.0, mid, h);
        let right = Rect::new(mid, 0.0, w - mid, h);
        self.canvas.fill_rect(left, [39, 32, 29, 255]);
        self.canvas.fill_rect(right, ORANGE);
        let s = scale as f32;
        self.canvas.draw_text_ellipsis(
            labels.0,
            left.inset(s, 9.0 * s, s, 9.0 * s),
            "sans-serif",
            14.0 * s,
            [255, 236, 227, 255],
        );
        self.canvas.draw_text_ellipsis(
            labels.1,
            right.inset(s, 9.0 * s, s, 9.0 * s),
            "sans-serif",
            14.0 * s,
            [24, 15, 10, 255],
        );
        self.show(scale)
    }

    fn show(&mut self, scale: i32) -> Result<(), Box<dyn std::error::Error>> {
        if !self.configured {
            return Ok(());
        }
        let w = self.canvas.width() as i32;
        let h = self.canvas.height() as i32;
        let (buffer, data) = self
            .pool
            .create_buffer(w, h, w * 4, wl_shm::Format::Argb8888)?;
        for (dst, src) in data
            .chunks_exact_mut(4)
            .zip(self.canvas.data().chunks_exact(4))
        {
            #[cfg(target_endian = "little")]
            dst.copy_from_slice(&[src[2], src[1], src[0], src[3]]);
            #[cfg(target_endian = "big")]
            dst.copy_from_slice(&[src[3], src[0], src[1], src[2]]);
        }
        let surface = self.layer.wl_surface();
        surface.set_buffer_scale(scale);
        buffer.attach_to(surface)?;
        surface.damage_buffer(0, 0, w, h);
        surface.commit();
        Ok(())
    }
}

impl HandoffOverlay {
    const STOP_SIZE: (u32, u32) = (290, 42);

    pub(crate) fn new(
        app: &AppState,
        qh: &QueueHandle<AppState>,
        mut broker: LocalHandoffBroker,
        output_name: &str,
        output: Rect,
        bounds: Option<Rect>,
        scale: i32,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let id = broker
            .view(Instant::now())
            .ok_or("handoff already closed")?
            .id;
        let wl_output = app
            .wl_outputs
            .get(output_name)
            .ok_or("handoff output missing")?;
        if !(1..=4).contains(&scale)
            || !output.width.is_finite()
            || !output.height.is_finite()
            || output.width <= 0.0
            || output.height <= 0.0
            || output.width * scale as f32 > 8192.0
            || output.height * scale as f32 > 8192.0
            || output.width * output.height * (scale * scale) as f32 > 16_777_216.0
        {
            return Err("invalid handoff output dimensions".into());
        }
        let target = if bounds.is_some() {
            Some(Overlay::new(
                app,
                qh,
                wl_output,
                (output.width as u32, output.height as u32),
                scale,
                "hyprdeck-handoff-cue",
                true,
            )?)
        } else {
            None
        };
        let stop = Overlay::new(
            app,
            qh,
            wl_output,
            Self::STOP_SIZE,
            scale,
            "hyprdeck-handoff-stop",
            false,
        )?;
        Ok(Self {
            broker,
            id,
            stop,
            target,
            output,
            bounds,
            scale,
            invoked: false,
            confirmed: false,
        })
    }

    pub(crate) fn contains(&self, id: &ObjectId) -> bool {
        self.stop.layer.wl_surface().id() == *id
            || self
                .target
                .as_ref()
                .is_some_and(|o| o.layer.wl_surface().id() == *id)
    }

    pub(crate) fn stop_surface(&self, id: &ObjectId) -> bool {
        self.stop.layer.wl_surface().id() == *id
    }

    pub(crate) fn stop_x(x: f64) -> bool {
        x >= f64::from(Self::STOP_SIZE.0) * 0.5
    }

    pub(crate) fn can_invoke(&self) -> bool {
        !self.invoked && self.stop.configured && self.target.as_ref().is_some_and(|o| o.configured)
    }

    pub(crate) fn invoke_clear(
        &mut self,
        now: Instant,
        observed: TargetObservation<'_>,
    ) -> Result<(), BrokerError> {
        if !self.can_invoke() {
            return Err(BrokerError::Busy);
        }
        self.broker
            .invoke(self.id, now, observed, InvokeHandle(1))?;
        self.invoked = true;
        let _ = self
            .stop
            .buttons(self.scale, ("Clear requested", "Stop Sentinel"));
        Ok(())
    }

    pub(crate) fn update_receipt(
        &mut self,
        now: Instant,
    ) -> Result<(), Box<dyn std::error::Error>> {
        if self.invoked
            && !self.confirmed
            && self.broker.action_pending(self.id, now) == Some(false)
        {
            self.confirmed = true;
            self.stop
                .buttons(self.scale, ("Display cleared", "Stop Sentinel"))?;
            tracing::info!("Calculator adapter verified the cleared display");
        }
        Ok(())
    }

    pub(crate) fn update_bounds(&mut self, bounds: Rect) -> Result<(), Box<dyn std::error::Error>> {
        if !self.bounds.is_some_and(|old| same_rect(old, bounds)) {
            self.bounds = Some(bounds);
            // Keep configure acknowledgement as the first-frame gate.
            if let Some(layer) = self.target.as_ref().filter(|o| o.configured) {
                let id = layer.layer.wl_surface().id();
                self.configured(&id)?;
            }
        }
        Ok(())
    }

    pub(crate) fn expired(&mut self) -> bool {
        self.broker.view(Instant::now()).is_none()
    }

    pub(crate) fn stop(&mut self) {
        self.broker.stop_local(self.id);
    }

    pub(crate) fn configured(&mut self, id: &ObjectId) -> Result<(), Box<dyn std::error::Error>> {
        let Some(view) = self.broker.view(Instant::now()) else {
            return Err("handoff expired".into());
        };
        if self.stop.layer.wl_surface().id() == *id {
            self.stop.configured = true;
            let label = if self.confirmed {
                "Display cleared"
            } else if self.invoked {
                "Clear requested"
            } else {
                "Clear calculator"
            };
            self.stop.buttons(self.scale, (label, "Stop Sentinel"))?;
        } else if let Some(target) = self.target.as_mut() {
            target.configured = true;
            draw_target(
                &mut target.canvas,
                self.output,
                self.scale as f32,
                Some(&view),
                self.bounds,
                PointerCue::Hidden,
            );
            target.show(self.scale)?;
        }
        Ok(())
    }
}

pub(crate) struct OfferOverlay {
    overlay: Overlay,
    scale: i32,
}

impl OfferOverlay {
    const SIZE: (u32, u32) = (390, 42);

    pub(crate) fn new(
        app: &AppState,
        qh: &QueueHandle<AppState>,
        output: &str,
        scale: i32,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let output = app.wl_outputs.get(output).ok_or("offer output missing")?;
        if !(1..=4).contains(&scale) {
            return Err("invalid offer scale".into());
        }
        Ok(Self {
            overlay: Overlay::new(
                app,
                qh,
                output,
                Self::SIZE,
                scale,
                "hyprdeck-handoff-offer",
                false,
            )?,
            scale,
        })
    }

    pub(crate) fn contains(&self, id: &ObjectId) -> bool {
        self.overlay.layer.wl_surface().id() == *id
    }

    pub(crate) fn configured(&mut self) -> Result<(), Box<dyn std::error::Error>> {
        self.overlay.configured = true;
        self.overlay
            .buttons(self.scale, ("Cancel", "Allow Calculator Clear"))
    }

    pub(crate) fn approve_x(&self, x: f64) -> bool {
        self.overlay.configured && x >= f64::from(Self::SIZE.0) * 0.5
    }
}

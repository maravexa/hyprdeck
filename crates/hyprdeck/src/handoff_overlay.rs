//! Compositor overlay surfaces for visible handoffs. This owns no input writer.
use std::time::Instant;

use hyprdeck_core::{
    Canvas, Rect,
    handoff::HandoffId,
    handoff_broker::LocalHandoffBroker,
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

use crate::AppState;

pub(crate) struct HandoffOverlay {
    pub(crate) broker: LocalHandoffBroker,
    id: HandoffId,
    stop: Overlay,
    target: Option<Overlay>,
    output: Rect,
    bounds: Option<Rect>,
    scale: i32,
}

struct Overlay {
    layer: LayerSurface,
    pool: SlotPool,
    canvas: Canvas,
    configured: bool,
}

impl Overlay {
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
    #[allow(dead_code, reason = "production grant entry point not connected")]
    const STOP_SIZE: (u32, u32) = (192, 42);

    #[allow(dead_code, reason = "production grant entry point not connected")]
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
        {
            return Err("invalid handoff output dimensions".into());
        }
        let make =
            |(w, h): (u32, u32), decoration: bool| -> Result<Overlay, Box<dyn std::error::Error>> {
                let surface = app.compositor_state.create_surface(qh);
                let layer = app.layer_shell.create_layer_surface(
                    qh,
                    surface,
                    Layer::Overlay,
                    Some(if decoration {
                        "hyprdeck-handoff-cue"
                    } else {
                        "hyprdeck-handoff-stop"
                    }),
                    Some(wl_output),
                );
                if decoration {
                    let empty = Region::new(&app.compositor_state)?;
                    layer.wl_surface().set_input_region(Some(empty.wl_region()));
                    layer.set_anchor(Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT);
                } else {
                    layer.set_anchor(Anchor::BOTTOM | Anchor::RIGHT);
                    layer.set_margin(0, 14, 52, 0);
                }
                layer.set_size(w, h);
                layer.set_exclusive_zone(-1);
                layer.set_keyboard_interactivity(KeyboardInteractivity::None);
                layer.commit();
                let w = w * scale as u32;
                let h = h * scale as u32;
                Ok(Overlay {
                    layer,
                    pool: SlotPool::new((w as usize * h as usize * 4).max(4096), &app.shm)?,
                    canvas: Canvas::new(w, h),
                    configured: false,
                })
            };
        let target = if bounds.is_some() {
            Some(make((output.width as u32, output.height as u32), true)?)
        } else {
            None
        };
        let stop = make(Self::STOP_SIZE, false)?;
        Ok(Self {
            broker,
            id,
            stop,
            target,
            output,
            bounds,
            scale,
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
            let stop = &mut self.stop;
            stop.configured = true;
            let s = self.scale as f32;
            let rect = Rect::new(
                0.0,
                0.0,
                stop.canvas.width() as f32,
                stop.canvas.height() as f32,
            );
            stop.canvas.fill_rect(rect, ORANGE);
            stop.canvas.draw_text_ellipsis(
                &format!("Stop {}", view.agent),
                rect.inset(s, 9.0 * s, s, 9.0 * s),
                "sans-serif",
                15.0 * s,
                [24, 15, 10, 255],
            );
            stop.show(self.scale)?;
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

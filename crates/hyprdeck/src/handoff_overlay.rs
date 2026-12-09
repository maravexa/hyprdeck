//! Compositor overlay surfaces for visible handoffs. This owns no input writer.
use std::time::Instant;

use hyprdeck_core::{
    Canvas, Rect,
    handoff_grant::CurrentWindow,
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

use crate::{
    AppState,
    handoff_protocol::{Scope, SemanticSession},
    handoff_session::same_rect,
};

pub(crate) struct HandoffOverlay {
    session: SemanticSession,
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

    fn consent(
        &mut self,
        scale: i32,
        scope: Scope,
        client_id: &str,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let s = scale as f32;
        let w = self.canvas.width() as f32;
        let h = self.canvas.height() as f32;
        let row_y = h - 40.0 * s;
        let background = Rect::new(0.0, 0.0, w, row_y);
        let cancel = Rect::new(0.0, row_y, w * 0.5, h - row_y);
        let allow = Rect::new(w * 0.5, row_y, w * 0.5, h - row_y);
        self.canvas.fill_rect(background, [24, 24, 33, 255]);
        self.canvas.fill_rect(cancel, [53, 45, 43, 255]);
        self.canvas.fill_rect(allow, ORANGE);
        for (label, rect, size, color) in [
            (
                format!("Local helper requests {}", client_id),
                Rect::new(12.0 * s, 5.0 * s, w - 24.0 * s, 22.0 * s),
                17.0 * s,
                [255, 236, 227, 255],
            ),
            (
                format!("{} · selected window only · 2 minutes", scope.permission()),
                Rect::new(12.0 * s, 29.0 * s, w - 24.0 * s, 23.0 * s),
                13.0 * s,
                [224, 207, 198, 255],
            ),
            (
                "Cancel".into(),
                cancel.inset(12.0 * s, 8.0 * s, 6.0 * s, 8.0 * s),
                14.0 * s,
                [255, 236, 227, 255],
            ),
            (
                "Allow this window".into(),
                allow.inset(12.0 * s, 8.0 * s, 6.0 * s, 8.0 * s),
                14.0 * s,
                [24, 15, 10, 255],
            ),
        ] {
            self.canvas
                .draw_text_ellipsis(&label, rect, "sans-serif", size, color);
        }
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
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(self.canvas.data().as_chunks::<4>().0.iter())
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
        mut session: SemanticSession,
        output_name: &str,
        output: Rect,
        bounds: Option<Rect>,
        scale: i32,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        session
            .view(Instant::now())
            .ok_or("handoff already closed")?;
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
            session,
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

    pub(crate) fn stop_x(x: f64) -> bool {
        x >= f64::from(Self::STOP_SIZE.0) * 0.5
    }

    pub(crate) fn reconcile(
        &mut self,
        now: Instant,
        window: &CurrentWindow,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let indicators_ready =
            self.stop.configured && self.target.as_ref().is_some_and(|o| o.configured);
        self.session.reconcile(now, window, indicators_ready)?;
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
        self.session.view(Instant::now()).is_none()
    }

    pub(crate) fn stop(&mut self) {
        self.session.stop();
    }

    pub(crate) fn configured(&mut self, id: &ObjectId) -> Result<(), Box<dyn std::error::Error>> {
        let Some(view) = self.session.view(Instant::now()) else {
            return Err("handoff expired".into());
        };
        if self.stop.layer.wl_surface().id() == *id {
            self.stop.configured = true;
            self.stop
                .buttons(self.scale, ("Window control active", "Stop control"))?;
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
    scope: Scope,
    app_id: String,
}

impl OfferOverlay {
    const SIZE: (u32, u32) = (620, 96);

    pub(crate) fn new(
        app: &AppState,
        qh: &QueueHandle<AppState>,
        output: &str,
        scale: i32,
        scope: Scope,
        app_id: String,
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
            scope,
            app_id,
        })
    }

    pub(crate) fn contains(&self, id: &ObjectId) -> bool {
        self.overlay.layer.wl_surface().id() == *id
    }

    pub(crate) fn configured(&mut self) -> Result<(), Box<dyn std::error::Error>> {
        self.overlay.configured = true;
        self.overlay.consent(self.scale, self.scope, &self.app_id)
    }

    pub(crate) fn approve_at(&self, position: (f64, f64)) -> bool {
        self.overlay.configured
            && position.0 >= f64::from(Self::SIZE.0) * 0.5
            && position.1 >= f64::from(Self::SIZE.1 - 40)
    }
}

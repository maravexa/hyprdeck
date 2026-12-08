//! Wayland delivers pointer events only to this client's surfaces. While a
//! side drawer is mapped, a transparent surface on each output receives the
//! first outside press. There is no pointer grab or event replay.
use smithay_client_toolkit::{
    compositor::{CompositorState, Region},
    shell::{
        WaylandSurface,
        wlr_layer::{Anchor, KeyboardInteractivity, Layer, LayerSurface},
    },
    shm::slot::SlotPool,
};
use wayland_client::{
    Proxy, QueueHandle,
    backend::ObjectId,
    protocol::{wl_output, wl_shm},
};
use wayland_protocols::wp::viewporter::client::{
    wp_viewport::WpViewport, wp_viewporter::WpViewporter,
};

use hyprdeck_core::{Edge, Panel};

use crate::AppState;

// Placing the cover below Overlay keeps the drawer and local handoff Stop
// controls usable. Exclude this client's bar strips on the same Top layer
// so a single press can directly toggle or switch drawers.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct BarStrips {
    top: u32,
    right: u32,
    bottom: u32,
    left: u32,
}

impl BarStrips {
    pub(crate) fn for_panels(panels: &[Panel]) -> Self {
        let mut bars = Self::default();
        for panel in panels.iter().filter(|p| p.surface_configured) {
            let (strip, thickness) = match panel.edge {
                Edge::Top => (&mut bars.top, panel.surface_height),
                Edge::Right => (&mut bars.right, panel.surface_width),
                Edge::Bottom => (&mut bars.bottom, panel.surface_height),
                Edge::Left => (&mut bars.left, panel.surface_width),
            };
            *strip = (*strip).max(thickness);
        }
        bars
    }

    fn workspace(self, width: i32, height: i32) -> (i32, i32, i32, i32) {
        let left = self.left.min(width as u32) as i32;
        let top = self.top.min(height as u32) as i32;
        let right = self.right.min(width as u32) as i32;
        let bottom = self.bottom.min(height as u32) as i32;
        (
            left,
            top,
            (width - left - right).max(0),
            (height - top - bottom).max(0),
        )
    }
}

pub(crate) struct DismissalSurface {
    // Drop must destroy the viewport role before dropping the layer/surface.
    viewport: WpViewport,
    layer: LayerSurface,
    pool: SlotPool,
    size: Option<(i32, i32)>,
    strips: BarStrips,
}

impl DismissalSurface {
    pub(crate) fn new(
        app: &AppState,
        qh: &QueueHandle<AppState>,
        output: &wl_output::WlOutput,
        viewporter: &WpViewporter,
        strips: BarStrips,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let pool = SlotPool::new(4, &app.shm)?;
        let surface = app.compositor_state.create_surface(qh);
        let viewport = viewporter.get_viewport(&surface, qh, ());
        let layer = app.layer_shell.create_layer_surface(
            qh,
            surface,
            Layer::Top,
            Some("hyprdeck-drawer-dismissal"),
            Some(output),
        );
        layer.set_anchor(Anchor::TOP | Anchor::RIGHT | Anchor::BOTTOM | Anchor::LEFT);
        layer.set_size(0, 0);
        // Request the complete output, then exclude bars in local input coordinates.
        layer.set_exclusive_zone(-1);
        layer.set_keyboard_interactivity(KeyboardInteractivity::None);
        layer.commit();
        Ok(Self {
            viewport,
            layer,
            pool,
            size: None,
            strips,
        })
    }

    pub(crate) fn matches(&self, surface: &ObjectId) -> bool {
        self.layer.wl_surface().id() == *surface
    }

    pub(crate) fn set_strips(
        &mut self,
        compositor: &CompositorState,
        strips: BarStrips,
    ) -> Result<(), Box<dyn std::error::Error>> {
        if self.strips != strips {
            self.strips = strips;
            if self.size.is_some() {
                self.set_input_region(compositor)?;
                self.layer.commit();
            }
        }
        Ok(())
    }

    pub(crate) fn configure(
        &mut self,
        compositor: &CompositorState,
        (width, height): (u32, u32),
    ) -> Result<(), Box<dyn std::error::Error>> {
        // Both axes are compositor-sized. Nonzero here also avoids an invalid
        // viewport request if an output is no longer available.
        let (width, height) = (i32::try_from(width)?, i32::try_from(height)?);
        if width == 0 || height == 0 {
            return Err("missing drawer dismissal surface size".into());
        }
        let first_frame = self.size.is_none();
        self.size = Some((width, height));
        self.viewport.set_destination(width, height);
        self.set_input_region(compositor)?;
        if first_frame {
            // Transparent at any output scale with only one SHM pixel.
            let (buffer, data) = self.pool.create_buffer(1, 1, 4, wl_shm::Format::Argb8888)?;
            data.fill(0);
            buffer.attach_to(self.layer.wl_surface())?;
            self.layer.wl_surface().damage_buffer(0, 0, 1, 1);
        }
        self.layer.commit();
        Ok(())
    }

    fn set_input_region(
        &self,
        compositor: &CompositorState,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let region = Region::new(compositor)?;
        let (width, height) = self.size.expect("configured layer size");
        let (x, y, w, h) = self.strips.workspace(width, height);
        if w > 0 && h > 0 {
            region.add(x, y, w, h);
        }
        self.layer
            .wl_surface()
            .set_input_region(Some(region.wl_region()));
        Ok(())
    }
}

impl Drop for DismissalSurface {
    fn drop(&mut self) {
        self.viewport.destroy();
    }
}

wayland_client::delegate_noop!(AppState: ignore WpViewporter);
wayland_client::delegate_noop!(AppState: ignore WpViewport);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dismissal_region_excludes_all_logical_bar_strips() {
        let bars = BarStrips {
            top: 28,
            right: 42,
            bottom: 56,
            left: 36,
        };
        assert_eq!(bars.workspace(1280, 720), (36, 28, 1202, 636));
        // A narrow output cannot make either region dimension negative.
        assert_eq!(bars.workspace(40, 45), (36, 28, 0, 0));
        assert_eq!(BarStrips::default().workspace(800, 600), (0, 0, 800, 600));
    }
}

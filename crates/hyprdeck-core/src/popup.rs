//! Popup dropdown system for panel modules.
//!
//! Provides the [`PopupContent`] trait that modules implement to supply
//! popup window content, and [`PopupState`] that the panel uses to track
//! the single active popup.
//!
//! The Wayland layer-surface lifecycle (creating / destroying the overlay
//! surface) is managed here: [`PopupState`] owns the [`LayerSurface`] and
//! SHM pool. Surface *creation* is delegated to the binary crate (which
//! has the compositor/layer_shell handles); once created the surface is
//! handed to [`PopupState::attach_surface`].

use smithay_client_toolkit::shell::WaylandSurface;
use smithay_client_toolkit::shell::wlr_layer::LayerSurface;
use smithay_client_toolkit::shm::slot::SlotPool;
use tiny_skia::{Pixmap, Transform};
use wayland_client::Proxy;
use wayland_client::backend::ObjectId;
use wayland_client::protocol::wl_shm;

use crate::action::Action;
use crate::geometry::{Point, Rect, Size};
use crate::module::{InputEvent, MouseButton, ThemeContext};
use crate::render::Canvas;

// ── Popup event result ─────────────────────────────────────────────────────────

/// Return value from [`PopupContent::handle_event`].
pub enum PopupEventResult {
    /// Event was not handled by the popup content.
    Ignored,
    /// Event was consumed; a redraw may be needed.
    Handled,
    /// Event triggered an action the panel should execute.
    Action(Action),
    /// Open the app context for a notification history card.
    OpenNotification(u64),
    /// The popup should close itself (e.g. item was selected).
    Close,
}

// ── PopupContent trait ─────────────────────────────────────────────────────────

/// Content rendered inside a popup window.
///
/// Modules that support a popup implement this trait and return an instance
/// from [`crate::module::PanelModule::popup_content`].
pub trait PopupContent: Send {
    /// Desired size of the popup window in logical pixels.
    fn desired_size(&self, theme: &ThemeContext) -> Size;

    /// Render the popup content into `canvas` within `bounds`.
    ///
    /// This is called with the popup's own pixmap, not the panel pixmap.
    /// `bounds` is typically `Rect::new(0.0, 0.0, width, height)`.
    fn render(&self, canvas: &mut Pixmap, theme: &ThemeContext, bounds: Rect);

    /// Handle an input event inside the popup.
    fn handle_event(&mut self, event: &InputEvent, bounds: Rect) -> PopupEventResult;

    /// Identity for the subsection selected by a composite trigger.
    fn view_key(&self) -> Option<&str> {
        None
    }

    /// Select a subsection in an existing drawer.
    fn select_view(&mut self, _view: &str) -> bool {
        false
    }

    /// Advance popup state by one tick. Returns `true` if a redraw is needed.
    fn update(&mut self) -> bool;

    /// Advance using the same wall-clock sample as this panel's modules.
    fn update_at(&mut self, _utc: chrono::DateTime<chrono::Utc>) -> bool {
        self.update()
    }

    /// Presentation zoom independent of the output's physical buffer scale.
    fn presentation_scale(&self) -> f32 {
        DEFAULT_POPUP_SCALE
    }

    /// Whether this popup needs frame callbacks beyond its normal update cadence.
    fn is_animating(&self) -> bool {
        false
    }

    /// Advance an animation, returning true only when it needs to be repainted.
    fn tick_animation(&mut self, _dt: f32) -> bool {
        false
    }

    /// Clear pointer-only cues when the cursor leaves the popup.
    fn pointer_left(&mut self) -> bool {
        false
    }

    /// Whether the popup is in an active drag state (e.g., slider being dragged).
    /// Prevents premature close when the pointer briefly leaves the popup bounds.
    fn is_dragging(&self) -> bool {
        false
    }
}

/// Default visual and interaction scale for module popups.
pub const DEFAULT_POPUP_SCALE: f32 = 2.0;

// The existing Pixmap rendering contract uses shared drawing primitives. Keep
// their transform scoped to this draw call (including unwinding), not to an output
// or global setting.
thread_local! { static DRAW_SCALE: std::cell::Cell<f32> = const { std::cell::Cell::new(1.0) }; }

pub fn raster_scale() -> f32 {
    DRAW_SCALE.get()
}

pub fn raster_transform() -> Transform {
    Transform::from_scale(raster_scale(), raster_scale())
}

pub fn raster_rect(r: Rect) -> Rect {
    let k = raster_scale();
    Rect::new(r.x * k, r.y * k, r.width * k, r.height * k)
}

/// Rasterize shared drawing primitives at the given logical-to-physical scale.
pub fn with_scale<T>(k: f32, draw: impl FnOnce() -> T) -> T {
    struct Restore(f32);
    impl Drop for Restore {
        fn drop(&mut self) {
            DRAW_SCALE.set(self.0);
        }
    }
    let _guard = Restore(DRAW_SCALE.replace(raster_scale() * k));
    draw()
}

/// Presentation zoom changes logical layout and input; output density changes
/// raster density only. No intermediate bitmap is enlarged.
struct ScaledPopupContent {
    inner: Box<dyn PopupContent>,
    scale: f32,
}

impl ScaledPopupContent {
    fn new(inner: Box<dyn PopupContent>, scale: f32) -> Self {
        Self {
            inner,
            scale: scale.max(1.0),
        }
    }

    fn logical_bounds(&self, bounds: Rect) -> Rect {
        Rect::new(
            bounds.x / self.scale,
            bounds.y / self.scale,
            bounds.width / self.scale,
            bounds.height / self.scale,
        )
    }

    fn logical_event(&self, event: &InputEvent) -> InputEvent {
        match event {
            InputEvent::MousePress { x, y, button } => InputEvent::MousePress {
                x: *x / self.scale,
                y: *y / self.scale,
                button: *button,
            },
            InputEvent::MouseRelease { x, y, button } => InputEvent::MouseRelease {
                x: *x / self.scale,
                y: *y / self.scale,
                button: *button,
            },
            InputEvent::MouseMove { x, y } => InputEvent::MouseMove {
                x: *x / self.scale,
                y: *y / self.scale,
            },
            InputEvent::Scroll { dx, dy } => InputEvent::Scroll { dx: *dx, dy: *dy },
            InputEvent::KeyPress { key, modifiers } => InputEvent::KeyPress {
                key: *key,
                modifiers: *modifiers,
            },
        }
    }
}

impl PopupContent for ScaledPopupContent {
    fn desired_size(&self, theme: &ThemeContext) -> Size {
        let size = self.inner.desired_size(theme);
        Size::new(size.width * self.scale, size.height * self.scale)
    }

    fn render(&self, canvas: &mut Pixmap, theme: &ThemeContext, bounds: Rect) {
        let logical = self.logical_bounds(bounds);
        with_scale(self.scale, || self.inner.render(canvas, theme, logical));
    }

    fn handle_event(&mut self, event: &InputEvent, bounds: Rect) -> PopupEventResult {
        let event = self.logical_event(event);
        self.inner.handle_event(&event, self.logical_bounds(bounds))
    }

    fn view_key(&self) -> Option<&str> {
        self.inner.view_key()
    }

    fn select_view(&mut self, view: &str) -> bool {
        self.inner.select_view(view)
    }

    fn update(&mut self) -> bool {
        self.inner.update()
    }

    fn update_at(&mut self, utc: chrono::DateTime<chrono::Utc>) -> bool {
        self.inner.update_at(utc)
    }

    fn is_animating(&self) -> bool {
        self.inner.is_animating()
    }

    fn tick_animation(&mut self, dt: f32) -> bool {
        self.inner.tick_animation(dt)
    }

    fn pointer_left(&mut self) -> bool {
        self.inner.pointer_left()
    }

    fn is_dragging(&self) -> bool {
        self.inner.is_dragging()
    }
}

// ── PopupState ─────────────────────────────────────────────────────────────────

/// Manages the single active popup for a panel.
///
/// Only one popup may be open at a time. Opening a new one closes the
/// previous one automatically.
///
/// The Wayland surface for the popup lives here. Surface *creation* is done
/// by the binary crate (which owns `CompositorState` / `LayerShell`); once
/// the surface exists it is handed in via [`PopupState::attach_surface`].
/// Dropping this struct (or calling [`PopupState::close`]) automatically
/// destroys the Wayland surface.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SidebarSide {
    Left,
    Right,
}

pub struct PopupState {
    /// ID of the module whose popup is open. `None` = no popup.
    pub active_module: Option<String>,
    /// Optional identity shared by multiple triggering widgets.
    pub active_group: Option<String>,
    /// Hover previews never accept input or take keyboard focus.
    pub is_hover_preview: bool,
    pub(crate) trigger_button: MouseButton,
    /// Popup content renderer.
    pub content: Option<Box<dyn PopupContent>>,
    /// Whether the popup content has changed and needs repainting.
    pub dirty: bool,
    /// Whether the compositor has sent a configure event for the popup surface.
    ///
    /// The Wayland protocol forbids attaching a buffer before the compositor
    /// sends the first configure. This is set to `true` in
    /// `LayerShellHandler::configure` and reset to `false` whenever the surface
    /// is destroyed (on `close()`).
    pub configured: bool,
    pub sidebar_side: Option<SidebarSide>,
    /// The `zwlr_layer_surface_v1` for this popup on the `Overlay` layer.
    /// `None` until [`attach_surface`][Self::attach_surface] is called.
    pub layer_surface: Option<LayerSurface>,
    /// SHM slot pool used to allocate pixel buffers for the popup surface.
    pub pool: Option<SlotPool>,
    /// Rendering canvas for the popup's pixel data.
    pub canvas: Option<Canvas>,
    /// Popup surface width in pixels (set by `attach_surface`).
    pub width: u32,
    /// Popup surface height in pixels (set by `attach_surface`).
    pub height: u32,
    buffer_scale: u32,
    trigger_bounds: Vec<Rect>,
}

impl PopupState {
    /// Create a new empty popup state (no popup open).
    pub fn new() -> Self {
        Self {
            active_module: None,
            active_group: None,
            is_hover_preview: false,
            trigger_button: MouseButton::Left,
            content: None,
            dirty: false,
            configured: false,
            sidebar_side: None,
            layer_surface: None,
            pool: None,
            canvas: None,
            width: 0,
            height: 0,
            buffer_scale: 1,
            trigger_bounds: Vec::new(),
        }
    }

    /// Close the active popup, destroying its Wayland surface if present.
    pub fn close(&mut self) {
        self.detach_surface();
        self.active_module = None;
        self.active_group = None;
        self.is_hover_preview = false;
        self.trigger_button = MouseButton::Left;
        self.content = None;
        self.dirty = false;
        self.trigger_bounds.clear();
    }

    pub fn detach_surface(&mut self) {
        self.layer_surface = None;
        self.pool = None;
        self.canvas = None;
        self.configured = false;
        self.sidebar_side = None;
        self.width = 0;
        self.height = 0;
        self.buffer_scale = 1;
    }

    pub fn view_key(&self) -> Option<&str> {
        self.content.as_ref()?.view_key()
    }

    pub fn select_view(&mut self, view: &str) -> bool {
        let changed = self
            .content
            .as_mut()
            .is_some_and(|content| content.select_view(view));
        self.dirty |= changed;
        changed
    }

    /// Open a popup for `module_id`, closing any existing popup first.
    ///
    /// This stores the content but does **not** create a Wayland surface.
    /// Surface creation is done by the binary crate via [`attach_surface`][Self::attach_surface]
    /// once the content's desired size is known and compositor handles are available.
    pub fn open(&mut self, module_id: String, content: Box<dyn PopupContent>) {
        self.close();
        self.replace_content(module_id, content);
    }

    /// Replace the content while the caller resolves whether the same sidebar can be reused.
    pub fn replace_content(&mut self, module_id: String, content: Box<dyn PopupContent>) {
        if self.sidebar_side.is_none() || self.is_hover_preview {
            self.detach_surface();
        }
        self.is_hover_preview = false;
        self.active_group = None;
        self.trigger_bounds.clear();
        self.active_module = Some(module_id);
        let zoom = content.presentation_scale();
        self.content = Some(Box::new(ScaledPopupContent::new(content, zoom)));
        self.dirty = true;
    }

    // ── Wayland surface management ────────────────────────────────────────────

    /// Attach a newly-created Wayland layer surface to this popup.
    ///
    /// Called by the binary crate after it has created the surface with the
    /// compositor and layer shell. The popup takes ownership and will destroy
    /// the surface when [`close`][Self::close] is called.
    pub fn attach_surface(
        &mut self,
        layer_surface: LayerSurface,
        pool: SlotPool,
        width: u32,
        height: u32,
    ) {
        // Drop any previously attached surface first.
        if let Some(old) = self.layer_surface.take() {
            tracing::warn!("Popup: replacing existing surface before attach");
            drop(old);
        }
        self.layer_surface = Some(layer_surface);
        self.pool = Some(pool);
        self.canvas = Some(Canvas::new(
            width * self.buffer_scale,
            height * self.buffer_scale,
        ));
        self.width = width;
        self.height = height;
        self.dirty = true;
    }

    /// Remember the triggering widget's rectangle in popup-local logical coordinates.
    pub fn set_trigger_bounds(&mut self, bounds: Vec<Rect>) {
        self.trigger_bounds = bounds;
    }

    /// All public dimensions and pointer coordinates stay surface-local logical pixels.
    pub fn resize_logical(&mut self, w: u32, h: u32) {
        self.width = w;
        self.height = h;
        if let Some(canvas) = &mut self.canvas {
            canvas.resize(w * self.buffer_scale, h * self.buffer_scale);
        }
        self.dirty = true;
    }

    pub fn set_buffer_scale(&mut self, scale: i32) {
        let k = scale.max(1) as u32;
        if self.buffer_scale != k {
            self.buffer_scale = k;
            self.resize_logical(self.width, self.height);
        }
    }

    /// Returns the Wayland `ObjectId` of the popup surface, if one exists.
    ///
    /// Used by the binary crate's `LayerShellHandler::configure` to route
    /// configure events to the correct surface.
    pub fn surface_id(&self) -> Option<ObjectId> {
        self.layer_surface.as_ref().map(|ls| ls.wl_surface().id())
    }

    /// Toggle: close if `module_id`'s popup is already open, otherwise open it.
    ///
    /// `content_fn` is only called when opening a new popup; it is not called
    /// when closing.
    pub fn toggle(&mut self, module_id: &str, content_fn: impl FnOnce() -> Box<dyn PopupContent>) {
        if self.active_module.as_deref() == Some(module_id) {
            self.close();
        } else {
            self.open(module_id.to_string(), content_fn());
        }
    }

    /// Returns `true` if a popup is currently open.
    pub fn is_open(&self) -> bool {
        self.active_module.is_some()
    }

    /// Let popup content clear its hover state on surface exit.
    pub fn pointer_left(&mut self) {
        if let Some(content) = &mut self.content {
            self.dirty |= content.pointer_left();
        }
    }

    /// Whether an open popup is requesting animation frames.
    pub fn is_animating(&self) -> bool {
        self.content
            .as_ref()
            .is_some_and(|content| content.is_animating())
    }

    /// Tick a popup effect without causing a redraw of the bar.
    pub fn tick_animation(&mut self, dt: f32) -> bool {
        let Some(content) = &mut self.content else {
            return false;
        };
        if !content.is_animating() {
            return false;
        }
        self.dirty |= content.tick_animation(dt);
        content.is_animating()
    }

    /// Tick the popup content. Returns `true` if a redraw is needed.
    pub fn update(&mut self) -> bool {
        self.update_at(chrono::Utc::now())
    }

    pub fn update_at(&mut self, utc: chrono::DateTime<chrono::Utc>) -> bool {
        if let Some(content) = &mut self.content
            && content.update_at(utc)
        {
            self.dirty = true;
            return true;
        }
        false
    }

    // ── Rendering ─────────────────────────────────────────────────────────────

    /// Render the popup to its own Wayland surface if dirty.
    ///
    /// Clears the `dirty` flag, renders the content into the internal canvas,
    /// then submits an SHM buffer to the compositor. Returns `true` if a frame
    /// was produced. No-ops when:
    /// - the compositor has not yet sent a configure event (`configured = false`), or
    /// - the popup is not dirty, or
    /// - no Wayland surface has been attached yet.
    pub fn frame(&mut self, theme: &ThemeContext) -> bool {
        if !self.configured {
            tracing::debug!("Popup not yet configured, skipping render");
            return false;
        }
        if !self.dirty || self.layer_surface.is_none() {
            return false;
        }
        self.dirty = false;

        let w = self.width;
        let h = self.height;
        let bounds = Rect::new(0.0, 0.0, w as f32, h as f32);

        if let (Some(canvas), Some(content)) = (self.canvas.as_mut(), self.content.as_ref()) {
            canvas.clear();
            let bg = theme.colors.background;
            let k = self.buffer_scale as f32;
            canvas.fill_rounded_rect(
                Rect::new(0., 0., w as f32 * k, h as f32 * k),
                [bg[0], bg[1], bg[2], 255],
                theme.border_radius * DEFAULT_POPUP_SCALE * k,
            );
            with_scale(k, || content.render(canvas.pixmap_mut(), theme, bounds));
        }

        self.submit_buffer();
        true
    }

    /// Submit the popup canvas pixels to the Wayland compositor via an SHM buffer.
    ///
    /// Structured identically to `Panel::submit_buffer`: pool borrow ends before
    /// the layer surface is used, avoiding overlapping mutable borrows.
    fn submit_buffer(&mut self) {
        let w = self.width * self.buffer_scale;
        let h = self.height * self.buffer_scale;

        // ── Phase 1: fill SHM buffer ──────────────────────────────────────────
        let buffer = {
            let Some(pool) = self.pool.as_mut() else {
                tracing::warn!("Popup has layer_surface but no shm pool");
                return;
            };
            let stride = w as i32 * 4;
            let (buffer, canvas_data) =
                match pool.create_buffer(w as i32, h as i32, stride, wl_shm::Format::Argb8888) {
                    Ok(pair) => pair,
                    Err(e) => {
                        tracing::error!("Failed to create popup shm buffer: {:?}", e);
                        return;
                    }
                };

            // tiny-skia premultiplied RGBA [R, G, B, A]
            // → Wayland ARGB8888 little-endian     [B, G, R, A]
            if let Some(canvas) = &self.canvas {
                let src = canvas.data();
                let copy_len = canvas_data.len().min(src.len());
                for i in 0..(copy_len / 4) {
                    canvas_data[i * 4] = src[i * 4 + 2]; // B
                    canvas_data[i * 4 + 1] = src[i * 4 + 1]; // G
                    canvas_data[i * 4 + 2] = src[i * 4]; // R
                    canvas_data[i * 4 + 3] = src[i * 4 + 3]; // A
                }
            }
            buffer
            // canvas_data and pool borrows released here
        };

        // ── Phase 2: attach and commit ────────────────────────────────────────
        let Some(layer_surface) = &self.layer_surface else {
            return;
        };
        let wl_surface = layer_surface.wl_surface();
        wl_surface.set_buffer_scale(self.buffer_scale as i32);
        if let Err(e) = buffer.attach_to(wl_surface) {
            tracing::error!("Failed to attach popup buffer: {:?}", e);
            return;
        }
        wl_surface.damage_buffer(0, 0, w as i32, h as i32);
        wl_surface.commit();
    }

    /// Render the popup content into an external `canvas` (for off-screen compositing).
    ///
    /// This variant does not use the popup's own Wayland surface. Used when the
    /// popup content is composited directly onto the panel pixmap rather than a
    /// separate overlay surface.
    pub fn render(&mut self, canvas: &mut Pixmap, theme: &ThemeContext, bounds: Rect) {
        if !self.dirty {
            return;
        }
        self.dirty = false;
        if let Some(content) = &self.content {
            with_scale(self.buffer_scale as f32, || {
                content.render(canvas, theme, bounds)
            });
        }
    }

    /// Forward an input event to the active popup content.
    ///
    /// Returns `None` if no popup is open. If the result is [`PopupEventResult::Close`]
    /// the popup is automatically closed before returning.
    pub fn handle_event(&mut self, event: &InputEvent, bounds: Rect) -> Option<PopupEventResult> {
        // Some compositors refocus the new layer directly after it appears,
        // even while the pointer is still over the original panel widget.
        // A second press then reaches this popup with out-of-surface coordinates.
        if let InputEvent::MousePress {
            x,
            y,
            button: MouseButton::Left,
        } = *event
        {
            let point = Point::new(x, y);
            if !bounds.contains(point)
                && self
                    .trigger_bounds
                    .iter()
                    .any(|trigger| trigger.contains(point))
            {
                self.close();
                return Some(PopupEventResult::Close);
            }
        }
        let content = self.content.as_mut()?;
        let result = content.handle_event(event, bounds);
        match &result {
            PopupEventResult::Handled => {
                self.dirty = true;
            }
            PopupEventResult::Close => {
                self.close();
            }
            _ => {}
        }
        Some(result)
    }
}

impl Default for PopupState {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct NullPopup;

    impl PopupContent for NullPopup {
        fn desired_size(&self, _theme: &ThemeContext) -> Size {
            Size::new(100.0, 100.0)
        }
        fn render(&self, _canvas: &mut Pixmap, _theme: &ThemeContext, _bounds: Rect) {}
        fn handle_event(&mut self, _event: &InputEvent, _bounds: Rect) -> PopupEventResult {
            PopupEventResult::Ignored
        }
        fn update(&mut self) -> bool {
            false
        }
    }

    struct UpdatingPopup {
        updates: u8,
    }

    impl PopupContent for UpdatingPopup {
        fn desired_size(&self, _theme: &ThemeContext) -> Size {
            Size::new(100.0, 100.0)
        }
        fn render(&self, _canvas: &mut Pixmap, _theme: &ThemeContext, _bounds: Rect) {}
        fn handle_event(&mut self, _event: &InputEvent, _bounds: Rect) -> PopupEventResult {
            PopupEventResult::Ignored
        }
        fn update(&mut self) -> bool {
            self.updates += 1;
            self.updates == 1
        }
    }

    #[test]
    fn device_density_never_changes_input_coordinates_or_keyboard_scroll() {
        let popup = ScaledPopupContent::new(Box::new(NullPopup), 2.);
        for density in [1., 2.] {
            with_scale(density, || {
                let area = popup.logical_bounds(Rect::new(0., 0., 400., 200.));
                assert_eq!((area.width, area.height), (200., 100.));
                for evt in [
                    InputEvent::MouseMove { x: 250., y: 96. },
                    InputEvent::MousePress {
                        x: 250.,
                        y: 96.,
                        button: crate::MouseButton::Left,
                    },
                    InputEvent::MouseRelease {
                        x: 250.,
                        y: 96.,
                        button: crate::MouseButton::Left,
                    },
                ] {
                    match popup.logical_event(&evt) {
                        InputEvent::MouseMove { x, y }
                        | InputEvent::MousePress { x, y, .. }
                        | InputEvent::MouseRelease { x, y, .. } => assert_eq!((x, y), (125., 48.)),
                        _ => panic!(),
                    }
                }
                assert!(matches!(
                    popup.logical_event(&InputEvent::Scroll { dx: 0., dy: 1. }),
                    InputEvent::Scroll { dy: 1., .. }
                ));
            })
        }
    }

    #[test]
    fn popup_state_starts_closed() {
        let state = PopupState::new();
        assert!(!state.is_open());
        assert!(state.active_module.is_none());
    }

    #[test]
    fn open_sets_active_module() {
        let mut state = PopupState::new();
        state.open("clock".into(), Box::new(NullPopup));
        assert!(state.is_open());
        assert_eq!(state.active_module.as_deref(), Some("clock"));
        assert!(state.dirty);
    }

    #[test]
    fn close_clears_state() {
        let mut state = PopupState::new();
        state.open("clock".into(), Box::new(NullPopup));
        state.close();
        assert!(!state.is_open());
        assert!(state.active_module.is_none());
        assert!(!state.dirty);
    }

    #[test]
    fn toggle_opens_when_closed() {
        let mut state = PopupState::new();
        state.toggle("clock", || Box::new(NullPopup));
        assert!(state.is_open());
        assert_eq!(state.active_module.as_deref(), Some("clock"));
    }

    #[test]
    fn toggle_closes_when_same_module_open() {
        let mut state = PopupState::new();
        state.toggle("clock", || Box::new(NullPopup));
        state.toggle("clock", || Box::new(NullPopup));
        assert!(!state.is_open());
    }

    #[test]
    fn toggle_switches_to_different_module() {
        let mut state = PopupState::new();
        state.toggle("clock", || Box::new(NullPopup));
        state.toggle("network", || Box::new(NullPopup));
        assert!(state.is_open());
        assert_eq!(state.active_module.as_deref(), Some("network"));
    }

    #[test]
    fn handle_event_returns_none_when_closed() {
        let mut state = PopupState::new();
        let event = InputEvent::MouseMove { x: 0.0, y: 0.0 };
        assert!(state.handle_event(&event, Rect::default()).is_none());
    }

    #[test]
    fn update_marks_popup_dirty_when_content_changes() {
        let mut state = PopupState::new();
        state.open("test".into(), Box::new(UpdatingPopup { updates: 0 }));
        state.dirty = false;
        assert!(state.update());
        assert!(state.dirty);
        state.dirty = false;
        assert!(!state.update());
        assert!(!state.dirty);
    }
}

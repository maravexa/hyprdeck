//! Workspace switcher module.
//!
//! Reads `HyprState` on every tick and renders a row of clickable workspace
//! indicators.  Left-click switches to the workspace; middle-click moves the
//! focused window there.

use serde::Deserialize;

use hyprdeck_core::{
    Action, ConfigField, ConfigFieldType, EventResult, InputEvent, ModuleConfigSchema, MouseButton,
    PanelModule, Pixmap, Rect, ResolvedWorkspacesStyle, Size, ThemeContext, UpdateContext,
    Workspace,
};

use crate::render_utils;

// ── Config ────────────────────────────────────────────────────────────────────

/// Configuration for the workspace switcher module.
#[derive(Debug, Default, Deserialize)]
pub struct WorkspacesConfig {
    /// Display workspace names instead of numeric IDs.
    #[serde(default)]
    pub show_names: bool,
    /// Hide workspaces that contain no windows (only show occupied ones).
    #[serde(default)]
    pub hide_empty: bool,
    /// Highlight workspaces with urgent windows using the urgent colour.
    #[serde(default = "default_true")]
    pub highlight_urgent: bool,
}

fn default_true() -> bool {
    true
}

/// Hyprland uses ID 10 for the workspace reached by Super+0.
pub(crate) fn workspace_number_label(id: i32) -> String {
    if id == 10 { "0".into() } else { id.to_string() }
}

/// Keep the keyboard's zero workspace first, without changing IPC IDs.
pub(crate) fn workspace_display_key(id: i32) -> (bool, i32) {
    (id != 10, id)
}

fn numeric_label_size(label: &str, slot: f32, font: &str) -> f32 {
    let max_size = (slot * 0.70).floor().max(1.0);
    let max_width = (slot - 4.0).max(1.0);
    let mut size = max_size;
    while size > 1.0 && render_utils::measure_text_line_bold(label, font, size) > max_width {
        size -= 1.0;
    }
    size
}

fn workspace_colors(
    workspace: &Workspace,
    output_name: &str,
    active_id: i32,
    highlight_urgent: bool,
    style: &ResolvedWorkspacesStyle,
    urgent_color: [u8; 4],
) -> ([u8; 4], [u8; 4]) {
    let is_remote = !workspace.monitor.is_empty() && workspace.monitor != output_name;
    let is_active = !is_remote && workspace.id == active_id;
    let is_urgent = highlight_urgent && workspace.has_urgent;

    if is_remote && is_urgent {
        (
            style.remote_urgent_background,
            style.remote_urgent_foreground,
        )
    } else if is_remote {
        (style.remote_background, style.remote_foreground)
    } else if is_active {
        (style.active_background, style.active_foreground)
    } else if is_urgent {
        (urgent_color, style.inactive_foreground)
    } else {
        (style.inactive_background, style.inactive_foreground)
    }
}

// ── Module ────────────────────────────────────────────────────────────────────

/// Runtime state for the workspace switcher.
pub struct WorkspacesModule {
    config: WorkspacesConfig,
    /// Snapshot of workspaces from the last `update()` call.
    workspaces: Vec<Workspace>,
    active_id: i32,
    handoff_workspace: Option<i32>,
    hovered: Option<i32>,
    /// Output whose panel owns this module. Needed at render time to make
    /// remote workspaces visibly distinct from local ones.
    output_name: String,
}

impl WorkspacesModule {
    pub fn new(config: WorkspacesConfig) -> Self {
        WorkspacesModule {
            config,
            workspaces: Vec::new(),
            active_id: 1,
            handoff_workspace: None,
            hovered: None,
            output_name: String::new(),
        }
    }

    /// Gap between adjacent slots.
    fn gap() -> f32 {
        2.0
    }

    /// Return the workspace at horizontal position `x` within `bounds`, if any.
    ///
    /// Slot positions are right-aligned within `bounds` to match `render()`.
    fn slot_at_x(&self, x: f32, bounds: Rect, slot: f32) -> Option<&Workspace> {
        let gap = Self::gap();
        let n = self.workspaces.len();
        for (i, ws) in self.workspaces.iter().enumerate() {
            let remaining = (n - i) as f32;
            let sx = bounds.x + bounds.width - remaining * slot - (remaining - 1.0) * gap;
            if x >= sx && x < sx + slot {
                return Some(ws);
            }
        }
        None
    }
}

impl PanelModule for WorkspacesModule {
    fn id(&self) -> &str {
        "workspaces"
    }

    fn desired_size(&self, theme: &ThemeContext) -> Size {
        // Match the logical content thickness used by the square workspace
        // buttons instead of deriving allocation from a different font size.
        let estimated_slot = theme.icon_slot_size;
        let count = self.workspaces.len().max(1) as f32;
        let gap = Self::gap();
        let w = count * estimated_slot + (count - 1.0).max(0.0) * gap;
        Size::new(w, estimated_slot)
    }

    fn update(&mut self, ctx: &UpdateContext<'_>) -> bool {
        // Use the active workspace for THIS monitor so each bar highlights the
        // workspace that is active on its own output, regardless of focus.
        let new_active = ctx
            .hypr_state
            .monitors
            .iter()
            .find(|m| m.name == ctx.output_name)
            .map(|m| m.active_workspace)
            .unwrap_or(ctx.hypr_state.active_workspace);

        let new_ws: Vec<Workspace> = {
            let mut ws: Vec<Workspace> = ctx.hypr_state.workspaces.clone();
            // Filter negative IDs (special workspaces) and empty workspaces if requested.
            ws.retain(|w| {
                if w.id < 0 {
                    return false;
                }
                if self.config.hide_empty {
                    // A workspace is occupied if any window lives in it.
                    let occupied = ctx
                        .hypr_state
                        .windows
                        .iter()
                        .any(|win| win.workspace_id == w.id);
                    return occupied || w.id == new_active;
                }
                true
            });
            ws.sort_by_key(|w| workspace_display_key(w.id));
            ws
        };

        let changed = new_ws != self.workspaces
            || new_active != self.active_id
            || self.output_name != ctx.output_name;
        if changed {
            self.workspaces = new_ws;
            self.active_id = new_active;
            self.output_name = ctx.output_name.to_owned();
        }
        changed
    }

    fn set_handoff_workspace(&mut self, workspace: Option<i32>) -> bool {
        if self.handoff_workspace == workspace {
            return false;
        }
        self.handoff_workspace = workspace;
        true
    }

    fn render(&self, canvas: &mut Pixmap, theme: &ThemeContext, bounds: Rect) {
        // Squares fill the full bar height — no top/bottom gap.
        let slot = bounds.height;
        let gap = Self::gap();
        let radius = theme.border_radius.min(slot / 2.0);
        let n = self.workspaces.len();

        for (i, ws) in self.workspaces.iter().enumerate() {
            // Right-align: slots are packed against the right edge of bounds.
            let remaining = (n - i) as f32;
            let sx = bounds.x + bounds.width - remaining * slot - (remaining - 1.0) * gap;
            let slot_rect = Rect::new(sx, bounds.y, slot, slot);

            // Remote urgency is intentionally muted: two monitor panels still
            // show attention, but only the owning monitor receives the bright
            // red signal.
            let ws_style = &theme.module_styles.workspaces;
            let (bg, text_color) = workspace_colors(
                ws,
                &self.output_name,
                self.active_id,
                self.config.highlight_urgent,
                ws_style,
                theme.colors.urgent,
            );

            let (bg, text_color) = if self.handoff_workspace == Some(ws.id) {
                (hyprdeck_core::handoff_visual::ORANGE, [24, 15, 10, 255])
            } else {
                (bg, text_color)
            };
            render_utils::fill_rounded_rect(canvas, slot_rect, bg, radius);
            if self.hovered == Some(ws.id) {
                let ink = if self.handoff_workspace == Some(ws.id) {
                    hyprdeck_core::handoff_visual::ORANGE
                } else {
                    ws_style.active_background
                };
                render_utils::paint_hover_with_ink(canvas, slot_rect, ink, 6.);
            }

            let font_family = theme
                .fonts
                .bold_family
                .as_deref()
                .unwrap_or(&theme.fonts.family);
            if self.config.show_names && !(ws.id == 10 && ws.name == "10") {
                // Keep named-workspace rendering and custom-theme behavior.
                render_utils::draw_text_centered(
                    canvas,
                    &ws.name,
                    slot_rect,
                    font_family,
                    (slot * 0.60).floor(),
                    text_color,
                );
            } else {
                let label = workspace_number_label(ws.id);
                let font_size = numeric_label_size(&label, slot, font_family);
                render_utils::draw_text_centered_bold(
                    canvas,
                    &label,
                    slot_rect,
                    font_family,
                    font_size,
                    text_color,
                );
            }
        }
    }

    fn handle_event(&mut self, event: &InputEvent, bounds: Rect) -> EventResult {
        // Slot size matches render(): squares fill the full bar height.
        let slot = bounds.height;

        match event {
            InputEvent::MouseMove { x, y } => {
                let next = if bounds.contains(hyprdeck_core::Point::new(*x, *y)) {
                    self.slot_at_x(*x, bounds, slot).map(|ws| ws.id)
                } else {
                    None
                };
                if std::mem::replace(&mut self.hovered, next) != next {
                    EventResult::Handled
                } else {
                    EventResult::Ignored
                }
            }
            InputEvent::MousePress { x, button, .. } => {
                if let Some(ws) = self.slot_at_x(*x, bounds, slot) {
                    let id = ws.id;
                    return match button {
                        MouseButton::Left => EventResult::Action(Action::HyprDispatch {
                            dispatch: format!("workspace {id}"),
                        }),
                        MouseButton::Middle => EventResult::Action(Action::HyprDispatch {
                            dispatch: format!("movetoworkspace {id}"),
                        }),
                        MouseButton::Right => EventResult::Ignored,
                    };
                }
                EventResult::Ignored
            }
            _ => EventResult::Ignored,
        }
    }

    fn paints_own_hover(&self) -> bool {
        true
    }

    fn pointer_left(&mut self) -> bool {
        self.hovered.take().is_some()
    }

    fn config_schema(&self) -> ModuleConfigSchema {
        ModuleConfigSchema {
            module_id: self.id().to_owned(),
            fields: vec![
                ConfigField {
                    key: "show_names".to_owned(),
                    label: "Show workspace names".to_owned(),
                    description: "Display workspace names instead of numbers.".to_owned(),
                    field_type: ConfigFieldType::Boolean { default: false },
                },
                ConfigField {
                    key: "hide_empty".to_owned(),
                    label: "Hide empty workspaces".to_owned(),
                    description: "Only show workspaces that contain at least one window."
                        .to_owned(),
                    field_type: ConfigFieldType::Boolean { default: false },
                },
                ConfigField {
                    key: "highlight_urgent".to_owned(),
                    label: "Highlight urgent".to_owned(),
                    description: "Use the urgent colour for workspaces with urgent windows."
                        .to_owned(),
                    field_type: ConfigFieldType::Boolean { default: true },
                },
            ],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hyprdeck_core::{HyprState, ResolvedModuleStyles, WindowInfo};

    fn state_with(workspaces: Vec<Workspace>, active: i32) -> HyprState {
        HyprState {
            workspaces,
            active_workspace: active,
            windows: Vec::new(),
            ..HyprState::default()
        }
    }

    #[test]
    fn larger_bold_workspace_labels_fit_two_digits() {
        let font = "sans-serif";
        let single = numeric_label_size("8", 34.0, font);
        let double = numeric_label_size("88", 34.0, font);
        assert!(single > 20.0 && double > 20.0);
        assert!(render_utils::measure_text_line_bold("88", font, double) <= 30.0);
        let tiny = numeric_label_size("108", 16.0, font);
        assert!(render_utils::measure_text_line_bold("108", font, tiny) <= 12.0);
    }

    #[test]
    fn native_panel_raster_keeps_two_digits_and_high_res_app_icon_in_place() {
        use crate::window_list::{WindowListConfig, WindowListModule, WindowListStyle};
        use hyprdeck_core::{
            AutoHideMode, ColorPalette, DisplayGeometry, Edge, FontConfig, HorizontalLayout,
            LayoutEngine, ModuleGroups, Padding, Panel, ResolvedSeparator, ResolvedStyle,
        };
        let mut styles = ResolvedModuleStyles::default();
        styles.workspaces.active_background = [40, 50, 60, 255];
        styles.workspaces.inactive_background = [40, 50, 60, 255];
        styles.workspaces.active_foreground = [255; 4];
        styles.workspaces.inactive_foreground = [255; 4];
        styles.window_list.active_background = [0, 0, 0, 255];
        styles.window_list.inactive_background = [0, 0, 0, 255];
        let style = ResolvedStyle {
            colors: ColorPalette {
                drawer: Default::default(),
                background: [0, 0, 0, 255],
                foreground: [255; 4],
                accent: [255; 4],
                urgent: [255; 4],
                separator: [0; 4],
            },
            fonts: FontConfig {
                family: "sans-serif".into(),
                bold_family: None,
                mono_family: None,
                size: 11.0,
            },
            bar_height: 34,
            padding: Padding::default(),
            border_radius: 0.0,
            background_opacity: 1.0,
            icon_padding: 0.0,
            separator: ResolvedSeparator::default(),
            module_gap: 0.0,
            verbose_text_padding: None,
            module_styles: styles,
        };
        let mut panel = Panel::new(
            Edge::Bottom,
            style,
            AutoHideMode::Disabled,
            LayoutEngine::Horizontal(HorizontalLayout::new()),
            ModuleGroups {
                start: vec!["window_list".into()],
                end: vec!["workspaces".into()],
                ..Default::default()
            },
            160,
            34,
        );
        let mut ws = WorkspacesModule::new(WorkspacesConfig::default());
        let mut tasks = WindowListModule::new(WindowListConfig {
            style: WindowListStyle::Icons,
            min_button_width: 38.0,
            max_button_width: 38.0,
            ..WindowListConfig::default()
        });
        let real = std::env::var("HYPRDECK_TASKBAR_REAL_ICON").ok();
        let class = real.as_deref().unwrap_or("fixture-app");
        let mut state = state_with(
            [1, 88]
                .into_iter()
                .map(|id| Workspace {
                    id,
                    name: id.to_string(),
                    monitor: "test".into(),
                    has_urgent: false,
                })
                .collect(),
            1,
        );
        state.windows.push(WindowInfo {
            address: "0x1".into(),
            title: "private sample".into(),
            class: class.into(),
            workspace_id: 1,
            is_focused: true,
            is_fullscreen: false,
            is_urgent: false,
        });
        let context = UpdateContext {
            now: chrono::Local::now(),
            hypr_state: &state,
            output_name: "test",
        };
        assert!(ws.update(&context));
        assert!(tasks.update(&context));
        panel.set_modules(vec![Box::new(ws), Box::new(tasks)]);
        let display = DisplayGeometry {
            bounds: Rect::new(0.0, 0.0, 160.0, 34.0),
            usable_region: None,
            edge_path: None,
        };
        panel.set_buffer_scale(2);
        assert!(panel.frame(&display));
        let pm = panel.canvas.pixmap();
        assert_eq!((panel.surface_width, panel.surface_height), (160, 34));
        assert_eq!((pm.width(), pm.height()), (320, 68));

        // Last 34 logical pixels form the right-aligned workspace with ID 88.
        let ink: Vec<_> = (252..320)
            .flat_map(|x| (0..68).map(move |y| (x, y)))
            .filter(|&(x, y)| pm.pixel(x, y).unwrap().red() > 150)
            .collect();
        assert!(ink.len() > 250);
        let min_x = ink.iter().map(|p| p.0).min().unwrap();
        let max_x = ink.iter().map(|p| p.0).max().unwrap();
        let min_y = ink.iter().map(|p| p.1).min().unwrap();
        let max_y = ink.iter().map(|p| p.1).max().unwrap();
        assert!(
            min_x >= 254 && max_x <= 317 && max_x - min_x >= 36,
            "both digits must fit the workspace square: {min_x}..{max_x}"
        );
        assert!(
            min_y >= 3 && max_y <= 64 && max_y - min_y >= 26,
            "text must fit one centered row: {min_y}..{max_y}"
        );

        if real.is_some() {
            let icon_pixels: Vec<_> = (0..76)
                .flat_map(|x| (0..68).map(move |y| (x, y)))
                .filter(|&(x, y)| {
                    let pixel = pm.pixel(x, y).unwrap();
                    pixel
                        .red()
                        .max(pixel.green())
                        .max(pixel.blue())
                        .saturating_sub(pixel.red().min(pixel.green()).min(pixel.blue()))
                        > 35
                })
                .collect();
            assert!(
                icon_pixels.len() > 950,
                "installed color icon was not rasterized at native 2×"
            );
            let min_ix = icon_pixels.iter().map(|p| p.0).min().unwrap();
            let max_ix = icon_pixels.iter().map(|p| p.0).max().unwrap();
            let min_iy = icon_pixels.iter().map(|p| p.1).min().unwrap();
            let max_iy = icon_pixels.iter().map(|p| p.1).max().unwrap();
            assert!(
                (43..=49).contains(&(max_ix - min_ix + 1))
                    && (43..=49).contains(&(max_iy - min_iy + 1)),
                "wrong icon extent {min_ix}..{max_ix} × {min_iy}..{max_iy}"
            );
            assert!(((min_ix + max_ix + 1) as f32 / 2.0 - 38.0).abs() <= 2.0);
            assert!(((min_iy + max_iy + 1) as f32 / 2.0 - 34.0).abs() <= 2.0);
            eprintln!(
                "native 2× icon: {min_ix}..{max_ix} × {min_iy}..{max_iy}; bold workspace 88: {min_x}..{max_x} × {min_y}..{max_y}"
            );
        }
        if let Some(path) = std::env::var_os("HYPRDECK_NATIVE_PANEL_QA_IMAGE") {
            pm.save_png(path).unwrap();
        }
    }

    #[test]
    fn update_detects_workspace_change() {
        let mut m = WorkspacesModule::new(WorkspacesConfig::default());
        let ws = vec![
            Workspace {
                id: 1,
                name: "1".into(),
                monitor: "HDMI-1".into(),
                has_urgent: false,
            },
            Workspace {
                id: 2,
                name: "2".into(),
                monitor: "HDMI-1".into(),
                has_urgent: false,
            },
        ];
        let state = state_with(ws.clone(), 1);
        let ctx = UpdateContext {
            now: chrono::Local::now(),
            hypr_state: &state,
            output_name: "",
        };
        assert!(m.update(&ctx), "first update should return true");
        assert!(!m.update(&ctx), "same state should return false");
    }

    #[test]
    fn update_hides_special_workspaces() {
        let mut m = WorkspacesModule::new(WorkspacesConfig::default());
        let ws = vec![
            Workspace {
                id: -1,
                name: "special".into(),
                monitor: "HDMI-1".into(),
                has_urgent: false,
            },
            Workspace {
                id: 1,
                name: "1".into(),
                monitor: "HDMI-1".into(),
                has_urgent: false,
            },
        ];
        let state = state_with(ws, 1);
        let ctx = UpdateContext {
            now: chrono::Local::now(),
            hypr_state: &state,
            output_name: "",
        };
        m.update(&ctx);
        assert_eq!(m.workspaces.len(), 1);
        assert_eq!(m.workspaces[0].id, 1);
    }

    #[test]
    fn remote_workspaces_use_muted_styles_and_keep_local_urgency_bright() {
        let styles = ResolvedModuleStyles::default().workspaces;
        let remote_urgent = Workspace {
            id: 2,
            name: "2".into(),
            monitor: "DP-2".into(),
            has_urgent: true,
        };
        let (remote_background, remote_foreground) =
            workspace_colors(&remote_urgent, "DP-1", 1, true, &styles, [255, 0, 0, 255]);
        assert_eq!(remote_background, styles.remote_urgent_background);
        assert_eq!(remote_foreground, styles.remote_urgent_foreground);

        let local_urgent = Workspace {
            monitor: "DP-1".into(),
            ..remote_urgent
        };
        let (local_background, _) =
            workspace_colors(&local_urgent, "DP-1", 1, true, &styles, [255, 0, 0, 255]);
        assert_eq!(local_background, [255, 0, 0, 255]);
    }

    #[test]
    fn hide_empty_keeps_active_workspace() {
        let mut m = WorkspacesModule::new(WorkspacesConfig {
            hide_empty: true,
            ..WorkspacesConfig::default()
        });
        let ws = vec![
            Workspace {
                id: 1,
                name: "1".into(),
                monitor: "HDMI-1".into(),
                has_urgent: false,
            },
            Workspace {
                id: 2,
                name: "2".into(),
                monitor: "HDMI-1".into(),
                has_urgent: false,
            },
        ];
        // Only workspace 2 has windows; 1 is active but empty.
        let mut state = state_with(ws, 1);
        state.windows = vec![WindowInfo {
            address: "0x1".into(),
            title: "app".into(),
            class: "App".into(),
            workspace_id: 2,
            is_focused: false,
            is_fullscreen: false,
            is_urgent: false,
        }];
        let ctx = UpdateContext {
            now: chrono::Local::now(),
            hypr_state: &state,
            output_name: "",
        };
        m.update(&ctx);
        // Workspace 1 should still be present because it is active.
        assert!(m.workspaces.iter().any(|w| w.id == 1));
    }

    #[test]
    fn slot_at_x_returns_correct_index() {
        let mut m = WorkspacesModule::new(WorkspacesConfig::default());
        m.workspaces = vec![
            Workspace {
                id: 1,
                name: "1".into(),
                monitor: "".into(),
                has_urgent: false,
            },
            Workspace {
                id: 2,
                name: "2".into(),
                monitor: "".into(),
                has_urgent: false,
            },
            Workspace {
                id: 3,
                name: "3".into(),
                monitor: "".into(),
                has_urgent: false,
            },
        ];
        let slot = 24.0_f32;
        let bounds = Rect::new(0.0, 0.0, 200.0, 32.0);
        // Slots are right-aligned within bounds (gap = 2.0):
        //   ws1 (i=0): sx = 200 - 3*24 - 2*2 = 124, centre = 136
        //   ws2 (i=1): sx = 200 - 2*24 - 1*2 = 150, centre = 162
        let ws = m.slot_at_x(136.0, bounds, slot);
        assert_eq!(ws.map(|w| w.id), Some(1));
        let ws2 = m.slot_at_x(162.0, bounds, slot);
        assert_eq!(ws2.map(|w| w.id), Some(2));
        // Below the first right-aligned slot — no workspace there.
        let none = m.slot_at_x(24.5, bounds, slot);
        let _ = none; // just assert no panic
    }

    #[test]
    fn hover_is_local_to_the_zero_cell_and_clears_on_leave() {
        let mut module = WorkspacesModule::new(WorkspacesConfig::default());
        module.workspaces = [10, 1]
            .into_iter()
            .map(|id| Workspace {
                id,
                name: id.to_string(),
                monitor: String::new(),
                has_urgent: false,
            })
            .collect();
        let bounds = Rect::new(0., 0., 66., 32.);
        let theme = crate::tests::icon_theme(32.);
        let render = |module: &WorkspacesModule| {
            let mut image = Pixmap::new(66, 32).unwrap();
            module.render(&mut image, &theme, bounds);
            image
        };
        let original = render(&module);
        assert!(matches!(
            module.handle_event(&InputEvent::MouseMove { x: 16., y: 16. }, bounds),
            EventResult::Handled
        ));
        let hovered = render(&module);
        assert_ne!(original.data(), hovered.data());
        for y in 0..32 {
            for x in 34..66 {
                assert_eq!(original.pixel(x, y), hovered.pixel(x, y));
            }
        }
        assert!(module.pointer_left());
        assert_eq!(original.data(), render(&module).data());
    }

    #[test]
    fn left_click_returns_dispatch_action() {
        let mut m = WorkspacesModule::new(WorkspacesConfig::default());
        m.workspaces = vec![Workspace {
            id: 3,
            name: "3".into(),
            monitor: "".into(),
            has_urgent: false,
        }];
        // handle_event uses bounds.height as slot size.
        // With 1 workspace and bounds 32×32, the single slot fills [0, 32).
        let bounds = Rect::new(0.0, 0.0, 32.0, 32.0);
        let result = m.handle_event(
            &InputEvent::MousePress {
                x: 16.0, // centre of the single workspace slot
                y: 16.0,
                button: MouseButton::Left,
            },
            bounds,
        );
        assert!(
            matches!(result, EventResult::Action(Action::HyprDispatch { dispatch }) if dispatch == "workspace 3")
        );
    }
}

#[cfg(test)]
#[test]
fn workspace_ten_displays_as_zero_without_wrapping_other_ids() {
    let mut ids: Vec<_> = (1..=10).collect();
    ids.sort_by_key(|&id| workspace_display_key(id));
    let bank: Vec<_> = ids.into_iter().map(workspace_number_label).collect();
    assert_eq!(bank, ["0", "1", "2", "3", "4", "5", "6", "7", "8", "9"]);
    assert_eq!(workspace_number_label(11), "11");
    assert_eq!(workspace_number_label(-99), "-99");
}

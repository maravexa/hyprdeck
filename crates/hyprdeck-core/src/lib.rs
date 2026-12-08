pub mod action;
pub mod app;
pub mod autohide;
pub mod config;
pub mod geometry;
pub mod handoff;
pub mod handoff_broker;
pub mod handoff_grant;
pub mod handoff_visual;
pub mod ipc;
pub mod layout;
pub mod module;
pub mod notification;
pub mod notification_history;
pub mod output;
pub mod panel;
pub mod popup;
pub mod render;
pub mod theme;
pub mod widgets;

// Re-export tiny_skia::Pixmap so downstream crates that implement PanelModule
// can name the type without adding tiny-skia as a direct dependency.
pub use tiny_skia::Pixmap;

// Flat re-exports of the most commonly used types.
pub use action::{Action, ActionError, dispatch_action};
pub use app::{App, ModuleFactory};
pub use autohide::{AnimPhase, AutoHideMode, AutoHideState};
pub use config::{
    CONFIG_CONTRACT_VERSION, Config, ConfigDiagnostic, ConfigError, ConfigPathError, ConfigSchema,
    DiagnosticSeverity, ModuleConfigs, NotificationAnchor, NotificationConfig, ThemeMetadata,
    ThemeOverrides, default_config_path,
};
pub use geometry::{DisplayGeometry, Edge, Point, Rect, Size};
pub use ipc::{
    CommandClient, EventSocket, HyprEvent, HyprIpc, HyprState, IpcError, MonitorInfo, WindowInfo,
    Workspace, WorkspaceRef,
};
pub use layout::{
    Axis, DockAnimState, DockLayout, DockLayoutConfig, HorizontalLayout, LayoutEngine,
    LayoutResult, ModuleGroups, ModuleSizeProvider, VerticalLayout,
};
pub use module::{
    ConfigField, ConfigFieldType, DisplayMode, EventResult, InputEvent, ModuleConfigSchema,
    MouseButton, PanelModule, ThemeContext, UpdateContext, keymod,
};
pub use notification::{
    NOTIFICATION_HEIGHT, Notification, NotificationAction, NotificationCenter, NotificationChange,
    NotificationPlacement, NotificationRequest, notification_placement, render_notification,
    render_notification_with_icon,
};
pub use output::OutputState;
pub use panel::{
    Color, ColorPalette, FontConfig, InputResult, Padding, Panel, ResolvedModuleStyles,
    ResolvedSeparator, ResolvedStyle, ResolvedWindowListStyle, ResolvedWorkspacesStyle,
};
pub use popup::{PopupContent, PopupEventResult, PopupState};
pub use render::Canvas;
pub use theme::{
    ButtonStyleDef, DockConfig, LayoutType, ModuleStyleMap, PanelDefinition, StyleDefinition,
    ThemeDefinition, WindowListStyleDef, WorkspacesStyleDef,
};

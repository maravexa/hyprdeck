pub mod calendar;
pub mod clock;
mod daemon_bar;
pub mod daemons;
mod daemons_snapshot;
pub mod favorites;
pub mod hyprcube;
pub mod icon_utils;
pub mod lunar;
pub mod menu;
pub mod network;
pub mod notification_card;
pub mod notification_drawer;
pub mod power;
pub mod quick_controls;
pub mod render_utils;
mod run_drawer;
mod service_inventory;
pub mod shell;
pub mod sound;
mod spacetime_weather;
mod status_tray;
pub mod time_details;
pub mod weather;
pub mod widget_tray;
mod window_layout;
pub mod window_list;
pub mod window_preview;
mod workspace_defaults;
pub mod workspace_drawer;
pub mod workspaces;

pub use calendar::CalendarModule;
pub use clock::ClockModule;
pub use favorites::FavoritesModule;
pub use hyprcube::HyprcubeModule;
pub use lunar::LunarModule;
pub use menu::MenuModule;
pub use network::NetworkModule;
pub use power::PowerModule;
pub use shell::ShellModule;
pub use sound::SoundModule;
pub use weather::WeatherModule;
pub use window_list::WindowListModule;
pub use workspaces::WorkspacesModule;

/// Instantiate a module by its string ID, consuming a raw TOML config value.
///
/// Returns `None` if `id` is not recognised.  Each module is responsible for
/// deserialising its own config section; unrecognised keys are silently ignored.
pub fn create_module(
    id: &str,
    mut config: toml::Value,
) -> Option<Box<dyn hyprdeck_core::PanelModule>> {
    let native_run = config
        .as_table_mut()
        .and_then(|table| table.remove("_native_run_drawer"))
        .and_then(|value| value.as_bool())
        .unwrap_or(false);
    let grouped = time_details::is_trigger(id)
        && config
            .as_table_mut()
            .and_then(|table| table.remove("_time_details_group"))
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
    let focus = config
        .as_table_mut()
        .and_then(|table| table.remove("_spacetime_focus"))
        .map(|value| time_details::FocusConfig::parse(&value))
        .unwrap_or_default();
    let module: Option<Box<dyn hyprdeck_core::PanelModule>> = match id {
        notification_drawer::ID => {
            Some(Box::new(notification_drawer::NotificationWidget::default()))
        }
        widget_tray::ID => Some(Box::new(widget_tray::WidgetTray::default())),
        quick_controls::ID => {
            let cfg = parse_module_config::<quick_controls::QuickControlsConfig>(id, config);
            Some(Box::new(quick_controls::QuickControls::new(cfg)))
        }
        daemons::ID => Some(Box::new(daemons::DaemonsModule)),
        daemon_bar::ID => Some(Box::new(daemon_bar::DaemonBar::new(parse_module_config::<
            daemon_bar::DaemonBarConfig,
        >(id, config)))),
        "calendar" => {
            let cfg = parse_module_config::<calendar::CalendarConfig>(id, config);
            Some(Box::new(if grouped {
                CalendarModule::new_time_details(cfg)
            } else {
                CalendarModule::new(cfg)
            }))
        }
        "clock" => {
            let cfg = parse_module_config::<clock::ClockConfig>(id, config);
            Some(Box::new(if grouped {
                ClockModule::new_time_details(cfg)
            } else {
                ClockModule::new(cfg)
            }))
        }
        workspace_drawer::ID => Some(Box::new(
            workspace_drawer::WorkspaceDrawerModule::with_pins(parse_module_config(id, config)),
        )),
        "workspaces" => {
            let cfg = parse_module_config::<workspaces::WorkspacesConfig>(id, config);
            Some(Box::new(WorkspacesModule::new(cfg)))
        }
        "weather" if grouped => {
            let lunar = config
                .as_table_mut()
                .and_then(|table| table.remove("_spacetime_location"))
                .and_then(|value| value.try_into().ok())
                .unwrap_or_default();
            let cfg = parse_module_config::<weather::WeatherConfig>(id, config);
            Some(Box::new(spacetime_weather::WeatherWidget::new(cfg, lunar)))
        }
        "weather" => {
            let cfg = parse_module_config::<weather::WeatherConfig>(id, config);
            Some(Box::new(WeatherModule::new(cfg)))
        }
        "lunar" => {
            let cfg = parse_module_config::<lunar::LunarConfig>(id, config);
            Some(Box::new(LunarModule::new(cfg)))
        }
        "network" => {
            let cfg = parse_module_config::<network::NetworkConfig>(id, config);
            Some(Box::new(NetworkModule::new(cfg)))
        }
        "menu_button" => {
            let cfg = parse_module_config::<menu::MenuConfig>(id, config);
            Some(Box::new(if native_run {
                MenuModule::new_run(cfg)
            } else {
                MenuModule::new(cfg)
            }))
        }
        "favorites" => {
            let cfg = parse_module_config::<favorites::FavoritesConfig>(id, config);
            Some(Box::new(FavoritesModule::new(cfg)))
        }
        "hyprcube" => {
            let cfg = parse_module_config::<hyprcube::HyprcubeConfig>(id, config);
            Some(Box::new(HyprcubeModule::new(cfg)))
        }
        "shell" => {
            let cfg = parse_module_config::<shell::ShellConfig>(id, config);
            Some(Box::new(ShellModule::new(cfg)))
        }
        "window_layout" => Some(Box::new(window_layout::WindowLayout::new())),
        "window_list" => {
            let cfg = parse_module_config::<window_list::WindowListConfig>(id, config);
            Some(Box::new(WindowListModule::new(cfg)))
        }
        "sound" => {
            let cfg = parse_module_config::<sound::SoundConfig>(id, config);
            Some(Box::new(SoundModule::new(cfg)))
        }
        "power" => {
            let cfg = parse_module_config::<power::PowerConfig>(id, config);
            Some(Box::new(PowerModule::new(cfg)))
        }
        unknown => {
            tracing::warn!("Unknown module ID: '{}' — skipping", unknown);
            None
        }
    };
    module.map(|module| {
        if grouped {
            Box::new(time_details::TimeTrigger::new(module, focus))
                as Box<dyn hyprdeck_core::PanelModule>
        } else {
            module
        }
    })
}

/// Deserialize a `toml::Value` into a module config struct, falling back to
/// `Default` on parse failure.
fn parse_module_config<T>(module_id: &str, value: toml::Value) -> T
where
    T: Default + serde::de::DeserializeOwned,
{
    match value.try_into() {
        Ok(c) => c,
        Err(e) => {
            tracing::warn!(
                "Failed to parse config for module '{}': {}. Using defaults.",
                module_id,
                e,
            );
            T::default()
        }
    }
}

/// Return the IDs of all built-in modules.
pub fn builtin_module_ids() -> &'static [&'static str] {
    &[
        "calendar",
        "clock",
        daemon_bar::ID,
        daemons::ID,
        "favorites",
        "hyprcube",
        "lunar",
        "menu_button",
        "network",
        notification_drawer::ID,
        "power",
        quick_controls::ID,
        "shell",
        "sound",
        "weather",
        widget_tray::ID,
        "window_layout",
        "window_list",
        "workspaces",
        workspace_drawer::ID,
    ]
}

/// Build the versioned editor contract for every registered built-in module.
///
/// The schemas remain owned by their module implementations; this aggregate is
/// the serialization boundary used by `hyprdeck --print-config-schema` and
/// external configuration editors.
pub fn builtin_config_schema() -> hyprdeck_core::ConfigSchema {
    let empty = || toml::Value::Table(toml::map::Map::new());
    let modules = builtin_module_ids()
        .iter()
        .map(|id| {
            create_module(id, empty())
                .expect("every registered built-in module must be constructible")
                .config_schema()
        })
        .chain(std::iter::once(time_details::config_schema()))
        .collect();
    hyprdeck_core::ConfigSchema::new(modules)
}

#[cfg(test)]
mod tests {
    use super::*;
    use hyprdeck_core::{
        ColorPalette, Edge, FontConfig, Padding, PanelModule, ResolvedModuleStyles, ThemeContext,
        ThemeDefinition,
    };

    fn empty_config() -> toml::Value {
        toml::Value::Table(toml::map::Map::new())
    }

    pub(super) fn icon_theme(slot_size: f32) -> ThemeContext {
        ThemeContext {
            colors: ColorPalette {
                drawer: Default::default(),
                background: [30, 30, 30, 255],
                foreground: [255, 255, 255, 255],
                accent: [80, 160, 255, 255],
                urgent: [255, 80, 80, 255],
                separator: [128, 128, 128, 128],
            },
            fonts: FontConfig {
                family: "sans-serif".to_owned(),
                size: 13.0,
                bold_family: None,
                mono_family: None,
            },
            padding: Padding {
                top: 4.0,
                right: 8.0,
                bottom: 4.0,
                left: 8.0,
            },
            border_radius: 0.0,
            opacity: 1.0,
            icon_slot_size: slot_size,
            icon_padding: 2.0,
            verbose_text_padding: 4.0,
            module_styles: ResolvedModuleStyles::default(),
        }
    }

    #[test]
    fn every_known_id_creates_a_module() {
        for id in builtin_module_ids() {
            let module = create_module(id, empty_config());
            assert!(module.is_some(), "create_module('{}') returned None", id,);
            let m = module.expect("just checked");
            assert_eq!(m.id(), *id, "module id() mismatch for '{}'", id);
        }
    }

    #[test]
    fn unknown_id_returns_none() {
        let result = create_module("nonexistent_module", empty_config());
        assert!(result.is_none());
    }

    #[test]
    fn none_config_uses_defaults() {
        // Empty table should work the same as no config
        let module = create_module("clock", empty_config());
        assert!(module.is_some());
        assert_eq!(module.expect("checked").id(), "clock");
    }

    #[test]
    fn invalid_config_falls_back_to_defaults() {
        // Pass an integer where a table is expected — should not panic
        let bad_config = toml::Value::Integer(42);
        let module = create_module("clock", bad_config);
        assert!(module.is_some());
        assert_eq!(module.expect("checked").id(), "clock");
    }

    #[test]
    fn available_modules_matches_registry() {
        let ids = builtin_module_ids();
        assert!(ids.contains(&widget_tray::ID));
        let unique = ids.iter().collect::<std::collections::HashSet<_>>();
        assert_eq!(unique.len(), ids.len(), "duplicate builtin module ID");
        for id in ids {
            assert!(
                create_module(id, empty_config()).is_some(),
                "builtin_module_ids contains '{}' but registry doesn't handle it",
                id,
            );
        }
    }

    #[test]
    fn config_schema_covers_registry_and_serializes() {
        let schema = builtin_config_schema();
        let ids = schema
            .modules
            .iter()
            .map(|module| module.module_id.as_str())
            .collect::<Vec<_>>();
        assert_eq!(&ids[..ids.len() - 1], builtin_module_ids());
        assert_eq!(ids.last(), Some(&time_details::ID));
        let json = serde_json::to_value(schema).unwrap();
        assert_eq!(json["contract_version"], 1);
    }

    #[test]
    fn module_with_valid_config_parses() {
        let mut table = toml::map::Map::new();
        table.insert("format".to_owned(), toml::Value::String("%H:%M:%S".into()));
        let config = toml::Value::Table(table);
        let module = create_module("clock", config);
        assert!(module.is_some());
    }

    #[test]
    fn each_time_trigger_constructs_the_same_sidebar_from_live_siblings() {
        let ids = ["lunar", "clock", "calendar"];
        let modules: Vec<_> = ids
            .iter()
            .map(|id| {
                let mut config = toml::map::Map::new();
                config.insert("_time_details_group".into(), toml::Value::Boolean(true));
                create_module(id, toml::Value::Table(config)).unwrap()
            })
            .collect();
        let theme = icon_theme(26.);
        for trigger in &modules {
            assert_eq!(trigger.popup_group(), Some(time_details::ID));
            let popup = trigger.grouped_popup_content(&modules).unwrap();
            assert_eq!(popup.presentation_scale(), 1.);
            assert_eq!(popup.desired_size(&theme).width, 412.);
        }
        for id in ids {
            assert_eq!(
                create_module(id, empty_config()).unwrap().popup_group(),
                None
            );
        }
    }

    #[test]
    fn icon_modules_share_slots_across_shipped_panel_thicknesses() {
        let shipped_themes = [
            include_str!("../../../themes/vexa/theme.toml"),
            include_str!("../../../themes/gnome_left/theme.toml"),
            include_str!("../../../themes/macos_dock/theme.toml"),
            include_str!("../../../themes/win7/theme.toml"),
            include_str!("../../../themes/winxp/theme.toml"),
        ];

        for source in shipped_themes {
            let definition = ThemeDefinition::from_toml(source).expect("shipped theme parses");
            for panel in definition.panels {
                let thickness = match panel.edge {
                    // A dock may omit its explicit thickness and use the
                    // resolver's 32px default.
                    Edge::Top | Edge::Bottom => panel.height.unwrap_or(32),
                    Edge::Left | Edge::Right => panel.width.unwrap_or(48),
                } as f32;
                let cross_padding = match panel.edge {
                    Edge::Top | Edge::Bottom => 8.0,
                    Edge::Left | Edge::Right => 16.0,
                };
                let slot_size = (thickness - cross_padding).max(1.0);
                let theme = icon_theme(slot_size);

                for (id, size) in [
                    (
                        "lunar",
                        lunar::LunarModule::new(lunar::LunarConfig::default()).desired_size(&theme),
                    ),
                    (
                        "network",
                        network::NetworkModule::new(network::NetworkConfig::default())
                            .desired_size(&theme),
                    ),
                    (
                        "power",
                        power::PowerModule::new(power::PowerConfig::default()).desired_size(&theme),
                    ),
                    (
                        "sound",
                        sound::SoundModule::new(sound::SoundConfig::default()).desired_size(&theme),
                    ),
                ] {
                    let expected = if id == "lunar" {
                        slot_size + 5.0
                    } else {
                        slot_size
                    };
                    assert_eq!(size.width, expected, "{id} width in {}", definition.name);
                    assert_eq!(size.height, slot_size, "{id} height in {}", definition.name);
                }
            }
        }
    }
}

#[cfg(test)]
mod popup_density_regression {
    use super::*;
    use hyprdeck_core::{Pixmap, PopupState, Rect, ThemeContext};
    fn test_theme() -> ThemeContext {
        use hyprdeck_core::{ColorPalette, FontConfig, Padding, ResolvedModuleStyles};
        ThemeContext {
            colors: ColorPalette {
                drawer: Default::default(),
                background: [30, 30, 30, 230],
                foreground: [255, 255, 255, 255],
                accent: [80, 160, 255, 255],
                urgent: [255, 80, 80, 255],
                separator: [128, 128, 128, 128],
            },
            fonts: FontConfig {
                family: "sans-serif".into(),
                size: 13.0,
                bold_family: None,
                mono_family: None,
            },
            padding: Padding::default(),
            border_radius: 0.0,
            opacity: 1.0,
            icon_slot_size: 24.0,
            icon_padding: 2.0,
            verbose_text_padding: 4.0,
            module_styles: ResolvedModuleStyles::default(),
        }
    }

    #[test]
    fn grouped_calendar_draws_an_edge_to_edge_grid_on_both_buffer_scales() {
        let theme = test_theme();
        let make = |id| {
            let mut table = toml::map::Map::new();
            table.insert("_time_details_group".to_owned(), toml::Value::Boolean(true));
            create_module(id, toml::Value::Table(table)).unwrap()
        };
        let modules: Vec<_> = ["clock", "calendar", "lunar"]
            .into_iter()
            .map(make)
            .collect();
        let calendar = modules[1].popup_content().unwrap().desired_size(&theme);
        let standalone = create_module("calendar", toml::Value::Table(Default::default()))
            .unwrap()
            .popup_content()
            .unwrap()
            .desired_size(&theme);
        assert!(calendar.height - standalone.height >= 36.);

        let clock_height = modules[0]
            .popup_content()
            .unwrap()
            .desired_size(&theme)
            .height;
        let calendar_top = 52 + 12 + (clock_height + 12.).ceil() as u32 + 8 + 6;
        for scale in [1_u32, 2] {
            let mut popup = PopupState::new();
            popup.open(
                time_details::ID.into(),
                modules[0].grouped_popup_content(&modules).unwrap(),
            );
            popup.set_buffer_scale(scale as i32);
            let mut pixels = Pixmap::new(412 * scale, 680 * scale).unwrap();
            popup.render(&mut pixels, &theme, Rect::new(0., 0., 412., 680.));
            // The weekday separator should cross both outer day columns, not
            // just the width of the smaller standalone calendar in the center.
            let y = (calendar_top + 28..calendar_top + 130).find(|&y| {
                let lit = |x| {
                    let mark = pixels.pixel(x * scale, y * scale).unwrap();
                    let above = pixels.pixel(x * scale, (y - 3) * scale).unwrap();
                    mark.red() > above.red() + 8
                };
                lit(34) && lit(377)
            });
            assert!(
                y.is_some(),
                "full-width calendar separator missing at {scale}x"
            );
        }
    }

    #[test]
    fn builtins_rasterize_at_native_output_density_without_changing_logical_size() {
        let theme = test_theme();
        for id in ["calendar", "clock", "power", "sound", "network", "lunar"] {
            let module = create_module(id, toml::Value::Table(Default::default())).unwrap();
            let mut popup = PopupState::new();
            popup.open(id.to_owned(), module.popup_content().unwrap());
            let size = popup.content.as_ref().unwrap().desired_size(&theme);
            let bounds = Rect::new(0., 0., size.width, size.height);
            for scale in [1, 2] {
                popup.set_buffer_scale(scale);
                popup.dirty = true;
                let mut pixels = Pixmap::new(
                    size.width.ceil() as u32 * scale as u32,
                    size.height.ceil() as u32 * scale as u32,
                )
                .unwrap();
                popup.render(&mut pixels, &theme, bounds);
                // Nearest-neighbor enlargement cannot make an edge vary within a zoom block.
                let side = 2 * scale as usize;
                let w = pixels.width() as usize;
                let detail = pixels
                    .pixels()
                    .chunks_exact(w)
                    .filter(|row| {
                        row.chunks_exact(side)
                            .any(|px| px[1..].iter().any(|v| v != &px[0]))
                    })
                    .count();
                assert!(
                    detail >= 3,
                    "{id} scale {scale}: only {detail} rows contain native detail"
                );
                assert_eq!(
                    popup.content.as_ref().unwrap().desired_size(&theme).width,
                    size.width
                );
            }
        }
    }
}

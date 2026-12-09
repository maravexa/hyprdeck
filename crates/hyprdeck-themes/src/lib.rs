pub mod defaults;
mod shared_colors;

pub use defaults::{embedded_theme_names, embedded_theme_toml};

use hyprdeck_core::ThemeDefinition;

/// Errors that can occur during theme loading.
#[derive(Debug)]
pub enum ThemeLoadError {
    /// The theme name was not found in embedded defaults or the user themes directory.
    NotFound(String),
    /// The theme TOML failed to parse.
    ParseError(toml::de::Error),
    /// An I/O error occurred reading a user theme file.
    Io(std::io::Error),
}

impl std::fmt::Display for ThemeLoadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ThemeLoadError::NotFound(name) => write!(f, "theme not found: {}", name),
            ThemeLoadError::ParseError(e) => write!(f, "theme parse error: {}", e),
            ThemeLoadError::Io(e) => write!(f, "theme I/O error: {}", e),
        }
    }
}

impl std::error::Error for ThemeLoadError {}

/// An existing user theme takes precedence over a retired built-in ID.
pub fn resolve_theme_id(name: &str) -> &str {
    if name == "gnome_classic" && !user_theme_path(name).is_some_and(|path| path.exists()) {
        "vexa"
    } else {
        name
    }
}

/// Include user theme directories alongside embedded themes for the editor.
pub fn available_theme_ids() -> Vec<String> {
    let mut ids: Vec<_> = embedded_theme_names()
        .into_iter()
        .map(str::to_owned)
        .collect();
    if let Some(dir) =
        config_dir().and_then(|base| std::fs::read_dir(base.join("hyprdeck/themes")).ok())
    {
        ids.extend(dir.filter_map(Result::ok).filter_map(|entry| {
            entry
                .path()
                .join("theme.toml")
                .is_file()
                .then(|| entry.file_name().into_string().ok())
                .flatten()
        }));
    }
    ids.sort_unstable();
    ids.dedup();
    ids
}

/// Load a [`ThemeDefinition`] by name.
///
/// Resolution order:
/// 1. `~/.config/hyprdeck/themes/<name>/theme.toml` (user override)
/// 2. Embedded shipped themes (compiled in via `include_dir!`)
pub fn load_theme(name: &str) -> Result<ThemeDefinition, ThemeLoadError> {
    let name = resolve_theme_id(name);
    let user_path = user_theme_path(name).filter(|path| path.exists());
    let mut theme = if let Some(path) = &user_path {
        let src = std::fs::read_to_string(path).map_err(ThemeLoadError::Io)?;
        ThemeDefinition::from_toml(&src)
    } else {
        let src =
            embedded_theme_toml(name).ok_or_else(|| ThemeLoadError::NotFound(name.to_owned()))?;
        ThemeDefinition::from_toml(src)
    }
    .map_err(ThemeLoadError::ParseError)?;
    if let Some(colors) = shared_palette(name) {
        apply_colors(&mut theme, colors, user_path.is_some());
    }
    Ok(theme)
}

fn shared_palette(name: &str) -> Option<shared_colors::SharedColors> {
    config_dir()
        .and_then(|dir| shared_colors::SharedColors::read(&dir))
        .or_else(|| {
            (name == "vexa")
                .then(shared_colors::SharedColors::installed_default)
                .flatten()
        })
}

/// Export the Vexa shader stops in the order used by the v1 palette provider.
/// HyprCube supplies the source colors through the same lookup as the theme loader.
pub fn vexa_midnight(theme_id: &str) -> Option<[String; 4]> {
    if resolve_theme_id(theme_id) != "vexa" {
        return None;
    }
    let colors = shared_palette("vexa")?;
    Some([
        colors.panel_background.unwrap_or(colors.surface),
        colors.background,
        colors.accent,
        colors.foreground,
    ])
}

fn apply_colors(
    theme: &mut ThemeDefinition,
    colors: shared_colors::SharedColors,
    user_theme: bool,
) {
    let style = theme.style.get_or_insert_with(Default::default);
    use hyprdeck_core::{ColorPalette, panel::DrawerColors};
    let parse = |s: &str| {
        ColorPalette::parse_hex(&format!("#{}", s.trim_start_matches('#')))
            .expect("validated palette color")
    };
    style.drawer = Some(DrawerColors {
        background: parse(&colors.background),
        card_background: parse(
            colors
                .card_background
                .as_ref()
                .unwrap_or(&colors.background),
        ),
        control_border: parse(colors.control_border.as_ref().unwrap_or(&colors.overlay)),
        control_primary_ink: parse(
            colors
                .control_primary_ink
                .as_ref()
                .unwrap_or(&colors.background),
        ),
        foreground: parse(&colors.foreground),
        accent: parse(&colors.accent),
        surface: parse(&colors.surface),
        separator: parse(&colors.overlay),
        emphasis: parse(colors.emphasis.as_ref().unwrap_or(&colors.accent)),
        muted: parse(colors.muted.as_ref().unwrap_or(&colors.overlay)),
        selection: parse(colors.selection.as_ref().unwrap_or(&colors.surface)),
    });
    if !user_theme && theme.name == "Vexa" {
        let hex = |value: &str| Some(format!("#{}", value.trim_start_matches('#')));
        for panel in &mut theme.panels {
            let active = colors.panel_active.as_ref().unwrap_or(&colors.accent);
            let inactive = colors.panel_inactive.as_ref().unwrap_or(&colors.surface);
            let fg = colors
                .panel_foreground
                .as_ref()
                .unwrap_or(&colors.foreground);
            let active_fg = colors
                .panel_active_text
                .as_ref()
                .unwrap_or(&colors.foreground);
            if let Some(style) = &mut panel.module_styles.window_list {
                style.active_background = hex(active);
                style.active_foreground = hex(active_fg);
                style.inactive_foreground = hex(fg);
                style.inactive_background =
                    Some(format!("#{}00", &inactive.trim_start_matches('#')[..6]));
            }
            if let Some(style) = &mut panel.module_styles.workspaces {
                style.active_background = hex(active);
                style.active_foreground = hex(active_fg);
                style.inactive_background = hex(inactive);
                style.inactive_foreground = hex(fg);
            }
        }
    }
    for (dest, shared) in [
        (
            &mut style.background_color,
            colors.panel_background.unwrap_or(colors.background),
        ),
        (
            &mut style.foreground_color,
            colors.panel_foreground.unwrap_or(colors.foreground),
        ),
        (
            &mut style.accent_color,
            colors.panel_accent.unwrap_or(colors.accent),
        ),
        (&mut style.urgent_color, colors.urgent),
        (
            &mut style.separator_color,
            colors.panel_separator.unwrap_or(colors.overlay),
        ),
    ] {
        if !user_theme || dest.is_none() {
            *dest = Some(format!("#{}", shared.trim_start_matches('#')));
        }
    }
}

/// Returns the path to a user-overridden theme directory, if the XDG config
/// directory can be determined.
fn user_theme_path(name: &str) -> Option<std::path::PathBuf> {
    let config_dir = config_dir()?;
    Some(
        config_dir
            .join("hyprdeck")
            .join("themes")
            .join(name)
            .join("theme.toml"),
    )
}

fn config_dir() -> Option<std::path::PathBuf> {
    std::env::var_os("XDG_CONFIG_HOME")
        .filter(|value| !value.is_empty())
        .map(std::path::PathBuf::from)
        .or_else(dirs_path)
}

fn dirs_path() -> Option<std::path::PathBuf> {
    let home = std::env::var_os("HOME")?;
    Some(std::path::Path::new(&home).join(".config"))
}

#[cfg(test)]
mod palette_tests {
    use super::*;
    #[test]
    fn standalone_vexa_active_buttons_match_the_installed_preset() {
        let base = embedded_theme_toml("vexa").unwrap();
        let theme = ThemeDefinition::from_toml(base).unwrap();
        let mut shared_theme = ThemeDefinition::from_toml(base).unwrap();
        let source = include_str!("../tests/fixtures/vexa.toml");
        apply_colors(
            &mut shared_theme,
            shared_colors::SharedColors::parse(source).unwrap(),
            false,
        );

        let buttons = &theme.panels[1].module_styles;
        let shared_buttons = &shared_theme.panels[1].module_styles;
        let normal = buttons.window_list.as_ref().unwrap();
        let installed = shared_buttons.window_list.as_ref().unwrap();
        assert_eq!(normal.active_foreground, installed.active_foreground);
        assert_eq!(normal.active_background, installed.active_background);
        let normal = buttons.workspaces.as_ref().unwrap();
        let installed = shared_buttons.workspaces.as_ref().unwrap();
        assert_eq!(normal.active_foreground, installed.active_foreground);
        assert_eq!(normal.active_background, installed.active_background);
    }

    #[test]
    fn shared_profiles_keep_panel_and_drawer_states_distinct() {
        let base = embedded_theme_toml("vexa").unwrap();
        let mut theme = ThemeDefinition::from_toml(base).unwrap();
        let source = include_str!("../tests/fixtures/vexa.toml");
        apply_colors(
            &mut theme,
            shared_colors::SharedColors::parse(source).unwrap(),
            false,
        );
        let style = theme.style.unwrap();
        assert_eq!(style.background_color.as_deref(), Some("#2e3436"));
        let drawer = style.drawer.unwrap();
        assert_eq!(drawer.emphasis, [0x6a, 0xde, 0xfa, 255]);
        assert_eq!(drawer.card_background, [0x15, 0x22, 0x38, 255]);
        assert_eq!(drawer.control_border, [0x6a, 0x80, 0x9e, 255]);
        assert_eq!(drawer.control_primary_ink, drawer.background);
        assert_eq!(
            theme.panels[1]
                .module_styles
                .workspaces
                .as_ref()
                .unwrap()
                .active_foreground
                .as_deref(),
            Some("#0b152b")
        );

        let mut theme = ThemeDefinition::from_toml(base).unwrap();
        let source = include_str!("../tests/fixtures/palette-v1-legacy.toml");
        apply_colors(
            &mut theme,
            shared_colors::SharedColors::parse(source).unwrap(),
            false,
        );
        let drawer = theme.style.unwrap().drawer.unwrap();
        assert_eq!(drawer.accent, [0x11, 0x66, 0xcc, 0x88]);
        assert_eq!(drawer.emphasis, drawer.accent);
        assert_eq!(drawer.muted, drawer.separator);
        assert_eq!(drawer.selection, drawer.surface);
        assert_eq!(drawer.card_background, drawer.background);
        assert_eq!(drawer.control_border, drawer.separator);
        assert_eq!(drawer.control_primary_ink, drawer.background);
    }

    #[test]
    fn partial_user_theme_keeps_explicit_accent() {
        let mut theme = ThemeDefinition::from_toml(
            "name='Local'\ndescription=''\npanels=[]\n[style]\naccent_color='#ff0077'",
        )
        .unwrap();
        let colors = shared_colors::SharedColors {
            background: "#112233".into(),
            foreground: "#eeeeee".into(),
            accent: "#00ff00".into(),
            urgent: "#ff0000".into(),
            surface: "#222233".into(),
            overlay: "#444455".into(),
            ..Default::default()
        };
        apply_colors(&mut theme, colors, true);
        let style = theme.style.unwrap();
        assert_eq!(style.accent_color.as_deref(), Some("#ff0077"));
        assert_eq!(style.background_color.as_deref(), Some("#112233"));
    }
}

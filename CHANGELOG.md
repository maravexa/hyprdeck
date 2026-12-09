# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.2.0] - 2026-12-09

Coordinated HyprSuite release with [HyprCube 0.2.0](https://github.com/maravexa/hyprcube/releases/tag/v0.2.0), [HyprSaver 0.4.9](https://github.com/maravexa/hyprsaver/releases/tag/v0.4.9).

### Added

- Workspace-aware app switcher, live window previews on supported Hyprland
  versions, status notifier tray, and on-demand read-only service inventory.
- Unified quick controls, notification history, and SpaceTime drawers.
  SpaceTime includes weather, air quality, UV, and local solar and lunar charts.
- HyprSaver integration for browsing shaders and palettes and launching local
  previews. The Vexa theme can provide the optional `vexa-midnight` palette.

### Changed

- Vexa is the default panel theme, with matching accent colors for the bars,
  drawers, and taskbar. App and workspace controls share the same hover style.
- Drawer tabs, secondary actions, and keyboard focus use distinct states under
  the shared Midnight Instrument styling. Orange agent and red dismiss colors
  remain semantic exceptions.
- Notification popups and history share the same card design, with actions
  when the originating app provides them and a dedicated Clear All control.
- Desktop notifications use the unified zbus 6 API and retain Rust 1.89 support;
  the unmaintained standalone wire/name/derive dependencies are removed.

- Source builds and all workspace crates now require Rust 1.89.0, matching
  cosmic-text 0.19 and image 0.25.10. Text shaping uses HarfRust; glyph
  rasterization and font fallback can differ from the earlier renderer.

### Fixed

- Panels use logical display dimensions on scaled and rotated outputs. The
  date widget reserves space for the full formatted date on one line.

- Notification startup refuses an occupied service name instead of replacing
  another daemon. Real private-bus tests cover zbus and independent GLib clients.
- Locked Quinn protocol/UDP and rustix patch releases resolve the current
  stream-limit, Retry-token, truncated-datagram and xattr-buffer advisories.

- Wayland readiness retains a borrowed connection descriptor and uses the fixed
  Tokio 1.53.3 registration API (RUSTSEC-2026-0386).

- Icon lookup uses freedesktop-icons 0.4 with the existing hicolor/PNG-first
  policy, corrected nearest-size selection and XDG pixmap fallback.

- The AUR recipe disables distro-level LTO to avoid unresolved `ring` symbols
  when Rust is configured to link with LLVM's `lld`.
- The Release workflow can be manually dispatched for an existing signed tag
  when repository Actions were disabled during the original tag push.

## [0.1.0] - 2026-09-02

### Fixed

- Updated transitive Wayland, TLS, QUIC, and concurrency dependencies to
  releases covering the RustSec advisories known at release time.
- Application entries resolve SVG icons and desktop-file class mappings, show
  icons in button mode, and use an initial tile when no icon is available.
- Menu clicks execute even when no prior pointer-motion event established the
  module's hover state.

- Starting HyprDeck again refreshes the existing process through a private
  runtime socket instead of creating another set of exclusive-zone panels.
- Popup surfaces remain open across brief pointer-leave events while moving
  between their panel button and popup content.
- The Vexa status group has additional spacing, and its menu button
  executes Hyprland's `$menu` variable with a documented fallback.
- Panel module actions (workspace switch, favorites launch, menu button, and
  window-list focus) are dispatched instead of being dropped by the binary.
- The `verbose_text_padding` theme key controls the gap between icon and
  readout in verbose display mode, defaulting to `bar_height / 8` when absent.
- The MSRV CI job uses Rust 1.85.0, and Dependabot does not update its pinned
  `dtolnay/rust-toolchain` action.
- The sound-module icon scales to the theme icon size and is centred in its
  slot.
- Adjacent status modules render with configurable horizontal `module_gap`
  spacing; the shipped themes define their own values.
- End-aligned modules retain their visual and pointer geometry, so workspace
  controls stay on the right and status-module popups open from the correct
  module bounds.
- The application-menu button draws a built-in fallback when the configured
  freedesktop icon is unavailable instead of rendering as an empty slot.

### Added

- A popup-free `hyprcube` launcher in every shipped theme, using the former
  menu-grid icon while the application menu uses a `>>` symbol.
- A shared 2× presentation scale for all module popup panels, including
  matching pointer-coordinate transforms and output-bound size caps.

- Keyboard input support for panel and popup surfaces. Key presses go to the
  module owning an open popup, or the hovered module; Esc closes a popup.
- `lunar` `render_mode` values `emoji` and `ascii`, alongside the default
  canvas renderer. The reserved `icons` value falls back to canvas with a
  warning.
- `icon` and `verbose` display modes for the `lunar`, `sound`, and `network`
  modules. `verbose` uses an icon-and-readout widget, and the three modules
  expose the setting through their configuration schemas.
- The public `hyprdeck_core::DisplayMode` enum and the
  `verbose_text_padding` theme style field.

### Breaking

- The configuration file is `hyprdeck.toml` at
  `$XDG_CONFIG_HOME/hypr/hyprdeck.toml`, or
  `~/.config/hypr/hyprdeck.toml` when `XDG_CONFIG_HOME` is unset. There is no
  automatic migration from `config.toml`.
- A missing configuration file is an error that identifies the checked path.
- `hyprdeck_core::default_config_path()` is the canonical configuration-path
  helper for downstream integrations.
- The network module's `display` setting accepts only `icon` or `verbose`;
  migrate prior `iconlabel` and `iconrate` values to `verbose`.

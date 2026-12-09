# HyprDeck

HyprDeck adds configurable panels, a taskbar, and a dock to Hyprland, with modules for workspaces, windows, and desktop controls.

[![CI](https://github.com/maravexa/hyprdeck/actions/workflows/ci.yml/badge.svg)](https://github.com/maravexa/hyprdeck/actions/workflows/ci.yml)
[![Crates.io](https://img.shields.io/crates/v/hyprdeck)](https://crates.io/crates/hyprdeck)
[![AUR](https://img.shields.io/aur/version/hyprdeck)](https://aur.archlinux.org/packages/hyprdeck)

## Requirements and quick start

HyprDeck runs in a Hyprland Wayland session and uses installed system fonts.
Source builds need Rust 1.89 or newer, pkg-config, and Wayland and xkbcommon
development headers.

```sh
cargo build --release --locked
./target/release/hyprdeck
```

`install.sh` builds and installs to `/usr/local/bin` using `sudo`. Add
`exec-once = hyprdeck` to `hyprland.conf` to start it with the session.

## Configuration

HyprDeck reads `$XDG_CONFIG_HOME/hypr/hyprdeck.toml`, normally under
`~/.config`. Vexa is the default theme. User theme files and supported
configuration overrides can customize the bar. HyprCube can supply shared
drawer and bar colors. Launch `hyprdeck` again to reload an existing instance.

## Integrations

HyprCube can edit Deck's theme and module configuration. The saver preview
uses HyprSaver when available. Enabled modules can use optional commands such
as `wpctl`, `pactl`, `amixer`, `hyprlock`, and `systemctl`. The menu uses
Hyprland's `$menu` command and falls back to `wofi`.

## Documentation and license

- [Configuration](docs/configuration.md), [modules](docs/modules.md), and [themes](docs/themes.md)
- [Known limitations](docs/known-limitations.md) and [documentation index](docs/README.md)
- [Changelog](CHANGELOG.md) and [contributing](CONTRIBUTING.md)
- [MIT License](LICENSE)

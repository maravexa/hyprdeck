# Modules

Built-in modules are registered in `hyprdeck-modules::create_module`. The
recognized IDs are `calendar`, `clock`, `favorites`, `hyprcube`, `lunar`,
`menu_button`, `network`, `power`, `shell`, `sound`, `weather`, `window_list`,
and `workspaces`. A theme places IDs in its panel arrays; the application then
passes the matching `[modules.<id>]` TOML table to the registry. `hyprcube` is
a direct launcher with no popup; its default icon is the desktop menu grid.
`menu_button` uses a compact `>>` label by default and executes Hyprland's
`$menu` variable.

## Application icons

Icon lookup keeps the `hicolor` theme, scale 1, and PNG-before-SVG preference;
it does not switch to the GTK icon theme automatically. Missing or undecodable
icons keep the existing application-initial fallback. freedesktop-icons 0.4
chooses the nearest available size by absolute distance and searches XDG
pixmap directories as well as icon directories. When no exact size exists,
or only an XDG pixmap is available, the selected icon can differ from 0.2.

## Lifecycle

A module implements the `hyprdeck_core::PanelModule` trait. All trait calls occur on the panel main thread.

1. `id()` returns a stable lowercase ID.
2. `desired_size()` reports its preferred bounds for the resolved theme.
3. `update()` receives the current time, Hyprland state, and output name; returning `true` schedules a redraw.
4. `render()` draws only within its provided bounds in the shared `tiny_skia::Pixmap`.
5. `handle_event()` returns `Ignored`, `Handled`, or an `Action` for panel dispatch.
6. `config_schema()` describes configuration fields for consumers of that API. Popup modules additionally opt in with `has_popup()` and provide `popup_content()`. Open popup content receives the regular module-update cadence through `PopupContent::update()`, so it can reflect shared asynchronous state without blocking rendering.

All popup content is presented at the shared 2× popup scale. Rendering and
pointer coordinates are transformed together, so hit targets and sliders stay
aligned with the enlarged content.

Modules that need I/O should keep `update()` non-blocking: start background work and move completed values into module state on a later update.

## Adding a built-in module

Add an implementation under `crates/hyprdeck-modules/src/`, export it from `lib.rs`, and add its ID to both `create_module()` and `builtin_module_ids()`. The registry test requires every listed ID to construct successfully and to agree with `id()`. Add the ID to a theme's `modules_start`, `modules_center`, or `modules_end` array to display it, and document its TOML table in [Configuration](configuration.md).

There is no runtime plug-in discovery: third-party modules require a source-level integration into the modules crate and registry.

## Testing

Run focused crate tests while developing:

```sh
cargo test -p hyprdeck-modules
cargo test -p hyprdeck-core
```

For a new module, test configuration deserialization/defaults, its event behavior, and rendering or sizing where practical. Keep the registry coverage test passing with `cargo test -p hyprdeck-modules`.

## Window list labels

In labeled styles, a task button shows only the application name by default.
Set `show_window_title = true` under `[modules.window_list]` to show a short,
distinct window or tab title when room allows. The `icons` style shows centered
icons without labels. HyprDeck prefers an icon source large enough for scaled
outputs, falling back to the best available icon.

## Popup rendering

Panels and dropdowns use logical coordinates for layout and hit testing. The shared renderer draws text
and geometry directly at the popup zoom and the output's integer Wayland buffer scale; moving
between differently scaled outputs does not change the logical dimensions of a dropdown.

## Lunar sky chart

The expanded Earth Moon widget shows the Moon's altitude and compass direction.
The sky chart is north-up: the rim is the local horizon, the centre is directly
overhead, and the marker shows the Moon now if it is up. The adjacent altitude
chart includes time below the horizon: six hours back through eighteen ahead.
Both refresh each minute without location services or network access. This is
the Moon's centre relative to a level horizon, not a weather or terrain forecast.
Other celestial bodies retain the phase-only view.

Rochester, NY is the default city. To change it, set both coordinates under
`[modules.lunar]`: `latitude` (positive north) and `longitude` (positive east);
`observer_name` is an optional label. Partial or invalid coordinates suppress
the chart rather than silently showing a different city's sky. The chart uses
[Schlyter's lunar orbital elements and perturbations](https://stjarnhimlen.se/comp/ppcomp.html)
with observer parallax; tests compare against
[JPL Horizons](https://ssd.jpl.nasa.gov/horizons/manual.html) airless azimuth/elevation.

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

## Luna and Sol sky charts

Luna (Moon) and Sol (Sun) share the location selected at the top of the
SpaceTime Details drawer with Clock and Calendar. Each card shows geometric
elevation and a matching up or down triangle in its title. Luna's title
shows illumination and phase; Sol's shows the countdown to the next sunrise
or sunset. The Sun and Moon advance clockwise with a trail that fades from solid to dashes to dots. The
separate elevation chart follows the chosen place's civil day. Rise and Set
show local times as overlays and leave the width of the chart unchanged. Click a sky card to expand its bearing
and visibility notes. Sol also shows daylight duration and solar noon.
UV is not inferred from elevation: it requires a separate weather data source.

Rochester, NY is the default observer location. To change the default,
set both coordinates under `[modules.lunar]`: `latitude` (positive north)
and `longitude` (positive east); `observer_name` is an optional label.
Partial or invalid coordinates suppress sky calculations rather than
silently choosing a different city. Coordinates use the device time zone;
named places and postal codes use their IANA time zone when known. The
location choice in the drawer does not alter configuration or the top bar.
Other celestial bodies retain the phase-only standalone view.

The Moon model uses
[Schlyter's lunar orbital elements and perturbations](https://stjarnhimlen.se/comp/ppcomp.html)
with observer parallax, checked against [JPL Horizons](https://ssd.jpl.nasa.gov/horizons/manual.html).
See the [U.S. Naval Observatory's rise and set definitions](https://aa.usno.navy.mil/faq/RST_defs)
for the difference between geometric elevation and visible rise and set.

### Offline observer data

The data file is `$XDG_DATA_HOME/hyprdeck/places.tsv` (default
`~/.local/share/hyprdeck/places.tsv`). Set `places_path` under
`[modules.lunar]` to override it. The application seeks sorted records
off the render thread; it does not load a worldwide index into memory or
send queries over the network. Without the file, preset places and
arbitrary signed coordinates still work. Coordinates without a known
time zone use the device clock, as labeled.

Build the index with `python3 tools/build_sky_places.py INPUT_DIRECTORY OUTPUT_FILE`.
Use `cities500.zip` and `admin1CodesASCII.txt` from the
[GeoNames gazetteer](https://download.geonames.org/export/dump/),
`allCountries.zip` from the [GeoNames postal export](https://download.geonames.org/export/zip/),
and optionally that export's `CA_full.csv.zip`, `GB_full.csv.zip`, and
`NL_full.csv.zip`. The converter preserves ambiguous results with region
and country labels and writes a separate provenance file. There is no
claim of every named place or postal code: the source's geographic
coverage and postal granularity vary. An explicit country code such as
`14564 US` disambiguates shared codes.

[GeoNames](https://www.geonames.org/export/) data is offered under the
[Creative Commons Attribution 4.0 license](https://creativecommons.org/licenses/by/4.0/).
The optional Great Britain file includes Royal Mail data, copyright and
database right 2022. The generated index is modified from these sources and
is not committed to this repository.

On a horizontal top bar, the center cluster shares one hover outline. Start and end widgets each get their own outline, with a darker fill behind the hovered cell or cluster.

On the Classic top bar the left and right cells are fixed squares; their hover outlines extend slightly past the cells. Run and Workspaces open on the left, between the panel bars. They share the existing one-drawer-at-a-time behavior with the right side. Run opens installed desktop apps, not arbitrary shell input.

Workspaces shows live thumbnails alongside the window names on stable Hyprland
0.57 or later with a `grim` build that supports `-T`. Older or unsupported
sessions retain compact cards. Only visible rows are requested, matched by
the compositor’s stable toplevel ID (not title or application name). Preview
pixels are kept in memory only while the drawer is open. No whole-screen
capture is substituted when a window cannot provide a thumbnail.

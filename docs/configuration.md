# Configuration

HyprDeck reads one TOML file at `$XDG_CONFIG_HOME/hypr/hyprdeck.toml`. If `XDG_CONFIG_HOME` is unset, it reads `$HOME/.config/hypr/hyprdeck.toml`. If the file or its `theme` setting is missing, HyprDeck starts with Vexa (`vexa`). Missing or invalid module tables fall back to that module's defaults (with a warning for invalid tables).

```toml
theme = "vexa"

[theme_overrides]
bar_opacity = 0.9
accent_color = "#ff6a00"
font_family = "Inter"
font_size = 12.0

[modules.clock]
format = "%H:%M"
```

`theme_overrides` accepts only `bar_opacity`, `accent_color`, `font_family`, and `font_size`. Colors accepted by the renderer use `#rrggbb` or `#rrggbbaa`.

Each `[modules.<id>]` table is passed to the module named by `<id>`. A table for a module not placed by the selected theme has no effect. Unknown keys in a valid module table are ignored by serde; use the field names below.

The default workspace bank is displayed as 0 through 9. The 0 label uses Hyprland workspace ID 10, so existing bindings and window placement keep working. Custom names remain available.

## Desktop notifications

HyprDeck can optionally provide the standard `org.freedesktop.Notifications`
D-Bus service. It is disabled by default so it never competes with an existing
notification daemon. Enable it explicitly after disabling any other daemon:

```toml
[notifications]
enabled = true
anchor = "top_right" # top_left, top_center, top_right, bottom_left, bottom_center, bottom_right
monitor = "focused"  # focused, primary, or a connector name such as "DP-2"
width = 360
margin_x = 16
margin_y = 16
gap = 10
max_visible = 4
default_timeout_ms = 5000

# Optional anchor-relative manual adjustment. Positive values move right/down.
offset_x = 0
offset_y = 0
```

Notifications appear as themed overlay surfaces on the selected output. The
newest notification is closest to the chosen anchor; extra notifications remain
queued until space is available. `primary` currently means the first monitor
reported by Hyprland, because Hyprland does not expose a separate primary flag.
`expire_timeout = 0` from a client stays visible until replaced or closed;
negative timeouts use `default_timeout_ms`. Left-click an application toast
to invoke its live default action or focus a verified sender window on its
workspace. Toasts without a verified target do nothing, and orange agent
receipts remain click-through.

## Module tables

| Module | Fields and defaults |
| --- | --- |
| `calendar` | `system = "gregorian"` (`gregorian`, `discordian`, `custom`); `show_week_numbers = false`; `first_day = "monday"`; optional `date_format` for Gregorian/custom output |
| `clock` | `format = "%H:%M"`; optional `secondary_timezone` |
| `favorites` | `entries = []`; optional `icon_size`; `show_running_indicator = true` |
| `hyprcube` | `command = "hyprcube"`; `icon = "start-here"`; launches HyprCube directly without a popup |
| `lunar` | `show_label = false`; `body = "luna"`; `locale = "en"`; `render_mode = "canvas"` (`canvas`, `icons`, `emoji`, `ascii`); `display = "icon"` (`icon`, `verbose`); optional `latitude`, `longitude`, `observer_name` for the [local sky chart](modules.md#luna-and-sol-sky-charts) |
| `menu_button` | `label = ">>"`; `icon = ""`; `action` defaults to the command in Hyprland's `$menu` variable, with `wofi --show drun` as a fallback |
| `network` | `display = "icon"`; optional `interface`; `poll_secs = 5` |
| `power` | `[modules.power.commands]` with `shutdown`, `reboot`, `logout`, `lock`, `suspend` command strings |
| `shell` | required `command`; `interval_secs = 5`; `max_chars = 64`; `timeout_secs = 5` |
| `sound` | `display = "icon"`; `backend = "auto"` (`auto`, `pipewire`, `pulseaudio`, `alsa`); `poll_interval_ms = 500`; `volume_step = 5`; `show_pavucontrol = true`; `show_mixer = false`; `show_input = true`; `show_applications = true`; `max_applications = 6` |
| `daemon_bar` | Desktop StatusNotifier tray apps are discovered automatically. Optional pinned exact app classes: `apps = "chatgpt"`. Vexa shows up to four top-bar icons. Left-click opens the Apps drawer; right-click focuses an existing app window without launching another copy. |
| `workspace_drawer` | Opens Apps, with live windows grouped by workspace and a Daemons tab for services. |
| `window_layout` | Vexa’s bottom-left control for tiling, split direction, floating and fullscreen. |
| `weather` | optional `location = "lat,lon"`; `unit = "celsius"` (`celsius`, `fahrenheit`); `refresh_minutes = 30` |
| `window_list` | `style = "buttons"` (`buttons`, `icons`, `iconlabel`); `current_workspace_only = true`; `max_button_width = 200.0`; `min_button_width = 60.0` |
| `workspaces` | `show_names = false`; `hide_empty = false`; `highlight_urgent = true` |

Some accepted fields are forward scaffolding and currently have no visible
effect: calendar `show_week_numbers` and `first_day`, clock
`secondary_timezone`, favorites `show_running_indicator`, and lunar `locale`.
See [Known limitations](known-limitations.md).

Examples:

```toml
[modules.weather]
location = "40.7128,-74.0060"
unit = "fahrenheit"

[modules.favorites]
show_running_indicator = true
entries = [
  { label = "Firefox", icon = "firefox", action = { type = "exec", command = "firefox" } },
]

[modules.menu_button]
action = { type = "hyprland_exec", variable = "menu", fallback = "wofi --show drun" }

[modules.power.commands]
lock = "hyprlock"
logout = "hyprctl dispatch exit"
```

The sound popup follows external volume and mute changes while it is open.
Dragging its slider coalesces writes, rather than starting an audio command for
every pointer-motion event. `show_pavucontrol = true` adds a themed launcher
for the system's advanced mixer below the built-in output control.

Set `show_mixer = true` to add themed default-input and per-application
playback controls below the output slider. The mixer uses `pactl -f json` and a
long-lived `pactl subscribe` listener, so it works with PulseAudio and
PipeWire's PulseAudio compatibility server without polling every popup frame.
With `backend = "auto"`, HyprDeck prefers this `pactl` control plane before
falling back to `wpctl` or ALSA.
Click an output or input label to cycle its default device. The expanded
controls gracefully remain absent when only `wpctl` or ALSA is available.
Middle-click an input or application slider to toggle its mute state. Monitor
sources are omitted from the input picker so it lists physical/capture inputs.

Actions are tagged TOML tables: `{ type = "exec", command = "program", args = [] }`, `{ type = "hypr_dispatch", dispatch = "workspace 2" }`, `{ type = "hyprland_exec", variable = "menu", fallback = "wofi --show drun" }`, or `{ type = "chain", actions = [...] }`. `hyprland_exec` reads the last active definition of the named variable from `hyprland.conf` and runs its command through the shell. `module_action` is parsed but currently reserved; see [known limitations](known-limitations.md).

For panel placement, layouts, and style settings, see [Themes](themes.md).

### Notification history

Vexa includes a white exclamation mark near the right end of the top
bar. The mark itself gently pulses cyan when history has cards and stays
white when the drawer is empty. With `HYPRDECK_REDUCED_MOTION` set, the cyan
mark stays steady. Click the mark to toggle the midnight-blue drawer on
that display, or press Escape to close it without dismissing any entries.

The drawer keeps up to 256 recent cards. Hover a card to reveal its red ×. Click the right-edge strip to dismiss
the card, then keep clicking in the same place to dismiss the cards that slide up. Toast timeouts and an application's
`CloseNotification` close the toast only; explicitly dismissing a drawer
card removes it from history too. The drawer runs along the right edge
between the bars. Toasts and drawer cards use the same app icon, typography,
and local received time. Older saved cards without a time remain blank.
Application notifications have cyan borders and local agent reload receipts
have orange borders and warm background shades. Normal cards wrap longer summaries of the message into two compact body rows.
Hover **Clear All** to preview with red borders which cards it will clear. Click a card to show all
of its saved text, then choose **Dismiss** or **Open**.
Open uses the application's own default notification action when available,
or switches to a single verified sender window. It is disabled when neither
is available, including for cards restored after a restart. The drawer never
runs a command or opens a link from the notification text.

History is stored only on this machine with private permissions under
`$XDG_STATE_HOME/hyprdeck-notification-history/` (defaulting to
`~/.local/state/hyprdeck-notification-history/`). It survives panel refresh,
process restart, and normal reboot without replaying old toasts. The oldest
entries are removed at the limit. Other themes can add `notification_history`
to a panel's module list. This is not a second notification daemon; application
history is available only for notifications HyprDeck receives. The top-bar
pair of exclamation marks is white when empty. Standard notifications color
the marks cyan, and agent receipts color them orange. When both types are
present, the newest retained item's color goes on the left. The count
remains in the drawer.

### Quick Controls drawer

The Vexa top bar groups Power, Sound, Network, and optional Screensaver under
the hamburger at the right edge, immediately after the alert mark. Power is
first by default. Its five square buttons are **LOCK**, **LOGOUT**, **SLEEP**,
**REBOOT**, and **OFF**. Click the card away from those buttons to see which
power profile is active and choose among those reported by `powerprofilesctl`,
when available. The active profile keeps a cyan outline even when not hovered.
Selecting a profile uses the system's normal authorization.
The GPU draw section uses a readable hardware power sensor and plots the last
two minutes of samples. History gaps mean nothing was sampled, not zero watts.
Its kWh/day estimate assumes that the measured draw stays constant; it is not a
measurement of whole-PC or wall power. Set `energy_rate_per_kwh` under
`[modules.quick_controls]` to a positive electricity price in USD/kWh if you
also want a GPU-only cost estimate. Omit the setting to hide the cost.

The Network card defaults to live upload (▲, neon yellow) and download
(▼, cyan) rates at the right of the title. Rates use bits per second with
adaptive units. The compact card does not repeat interface or IP information
unless chosen as its header focus. Expand for one row per active interface. Click a row to
graph that link's individual upload and download over the last minute; the
single-line compact header stays on the configured or default-route link.
The link icon shows connection status; expand for interfaces and addresses.
A fresh interface first needs two valid counter samples. Adjust master volume
directly from the compact Sound card.
Click a section title for details. The Screensaver card
only appears when HyprSaver is installed. With a compatible preview helper,
the expanded card shows an animated square and selectors for your configured
shader and palette playlists. Use the arrows to step through items or click
the current value to pick directly. The card does not write a playlist
selection back to your settings. **Preview** shows the current pair full
screen across connected outputs without locking; press Escape to return.
**Edit** opens the existing windowed playlist and palette editor for that
pair. The mini preview only renders while expanded and never captures the
desktop. Older helpers still permit opening the windowed editor.
**Unlock** collapses the cards so you can drag a
heading to reorder them. Saved orders are preserved and the drawer always opens
locked. Use the hamburger or Escape to close it.

Existing `[modules.sound]`, `[modules.network]`, and `[modules.power]` settings
carry into the drawer. Other layouts can opt in by replacing those top-panel
modules with `quick_controls`.

Use the pin button on a Quick Controls card to add or remove its shortcut
from the tray just left of Notifications. The gray divider on the tray's
right separates the pinned shortcuts from the fixed widgets. Clicking a pin
opens its card in the same Quick Controls drawer. A fresh profile pins Sound
only; changes are saved independently of card order.

**Workspace :: N** groups layout settings for the active workspace. Number 0
is shown as 0 even when the compositor uses workspace 10 internally. Dwindle,
Master, Scrolling, and Monocle are workspace layouts; switching layout can
rearrange already-open windows. Use **Restore previous** to clear a HyprDeck
layout override.

For newly opened windows, choose **App default**, **Tiled**, or **Floating**.
Dwindle additionally lets you set automatic split, a vertical divider (Side by
side), or a horizontal divider (Stacked). Existing window placement is
unchanged by these defaults. The focused-window buttons apply Tile, Float,
Maximize, or Fullscreen to the current window only. These are separate from
the saved settings. HyprDeck does not rewrite your Hyprland configuration.

Only one side drawer is open at a time, even across monitors. A different
drawer trigger replaces it; clicking the same trigger, the bar away from
its triggers, or the desktop closes it. The first click on the desktop or
an application dismisses the drawer, without also clicking through.

### Card heading readings

In HyprCube's HyprDeck settings, the focus choices select the reading at the
right of each card title; they leave controls and expanded details intact.
The equivalent configuration keys are listed here, with defaults in bold.
Use `none` on any card to hide its focus reading.

| Card | TOML table | Key | Choices |
| --- | --- | --- | --- |
| Power | `modules.quick_controls.focus` | `power` | **`profile`**, `gpu_watts`, `gpu_busy`, `none` |
| Sound | `modules.quick_controls.focus` | `sound` | **`volume`**, `mute`, `output`, `microphone`, `none` |
| Network | `modules.quick_controls.focus` | `network` | **`throughput`**, `upload`, `download`, `interface`, `ip`, `none` |
| Screensaver | `modules.quick_controls.focus` | `screensaver` | **`status`**, `shader`, `palette`, `none` |
| Clock | `modules.time_details.focus` | `clock` | **`none`**, `timezone`, `utc` |
| Calendar | `modules.time_details.focus` | `calendar` | **`year`**, `today`, `selected`, `none` |
| Weather | `modules.time_details.focus` | `weather` | **`source`**, `temperature`, `conditions`, `none` |
| Luna | `modules.time_details.focus` | `luna` | **`illumination`**, `phase`, `altitude`, `none` |
| Sol | `modules.time_details.focus` | `sol` | **`next_event`**, `daylight`, `altitude`, `none` |

### SpaceTime Details

Vexa keeps Weather, the Moon indicator, cyan clock, and date as four top-bar
widgets. The Earth Moon icon is cyan above the configured observer’s horizon
and dark gray below. Click any one to toggle the same right-edge drawer. Its sections are
Clock, Calendar, Weather, Luna, and Sol, in that order. The clock pairs a cyan digital
readout on the left with an analog dial on the right.

Weather shows the current condition as a compact icon and opens the Weather
card directly when clicked. The card shows temperature, feels-like temperature,
humidity, and wind. The top bar shows the full temperature beside the condition icon. Weather, clock,
and calendar scale together with the fixed panel content height; wider readings
use more horizontal space rather than shrinking or dropping their units.
Expand Weather for ten days of aligned hourly temperature, dew point, precipitation,
and wind charts. Hover for exact local-time readings. Vexa defaults to Fahrenheit; set `[modules.weather]` with
`unit = "celsius"` to use metric units. The shared SpaceTime selection determines
the weather location, not the standalone weather module’s `location` option.
HyprDeck sends the selected coordinates rounded to 0.01° to
[Open-Meteo](https://open-meteo.com/en/docs), not the location label. It refreshes
in the background, sharing one refresh between panels, and labels cached
conditions if a refresh fails.

The compact Weather card shows current U.S. Air Quality Index (AQI) and UV Index
(UVI). The expanded card adds hourly charts on the same local-time axis as the
ten-day forecast. AQI comes from [CAMS via Open-Meteo](https://open-meteo.com/en/docs/air-quality-api)
and may stop earlier than the weather forecast; missing values are never shown
as zero or extrapolated. AQI is a model estimate, not a nearby sensor reading.

The calendar shows the month in the center and the year on the right.
The calendar opens compact from any of the four widgets. Click Calendar to
expand day details, then select a date to see its holidays. Click month (or
season) to pick it from a list. Click year to scroll the available years or
type an exact year and press Enter. In the expanded view, click the Calendar
label to switch between Gregorian and Discordian. The Discordian
view uses five seasons and a five-day week.
The holiday list includes the standard nationwide
[U.S. federal holidays](https://www.opm.gov/policy-data-oversight/pay-leave/federal-holidays/)
and the canonical [Discordian holydays](https://www.principiadiscordia.com/book/41.php).
In both views, Discordian holydays use pure yellow (`#FFFF00`) apples. Date numbers stay centered and holiday icons sit in the upper-right corner. Federal holidays
have small cyan symbols, as does St. Patrick’s Day, marked separately as a
civil observance. The calendar and sky menus overlay the cards without
moving the surrounding content. The current date uses a cyan outline, not a
fill. A different date selected for details has a neutral outline. The open
drawer rolls over in the selected observer's time zone without a restart.
Press **Home** with the calendar focused to return to today. Luna and Sol
show signed altitude in the title, beside moon illumination and phase or the
countdown to the next sunrise/sunset. The Sun and Moon move clockwise around
the dial with a solid trail that breaks into dashes and then sparse dots. Rise and Set float above the horizon on the left and right of
the altitude charts, moving clear of the trace without shrinking it.

For the date grid headings:

```toml
[modules.calendar]
weekday_labels = "short" # Three letters (default); "single" uses one.
```

Use the location button next to SpaceTime Details to type a city name,
postal code (optionally add its country code), or signed latitude and
longitude such as `44.352, -68.225`. One location sets the drawer's clock,
calendar date, and both sky charts. The selection stays in effect across
drawer opens and monitors until the panel restarts or you choose another
location. This does not change the top bar or your saved default. Searches
never leave the computer. Named and postal searches use a local GeoNames
index; coordinates do not need it and use the device time zone.
See [offline observer data](modules.md#offline-observer-data).
Scroll to see lower sections on short displays. The GNOME date defaults to
the local `YYYY-MM-DD`, with time shown separately in the center. An explicit
`[modules.calendar]` `date_format` still takes precedence.

### Classic top-bar keyboard shortcuts

To enable the native Run and Workspaces shortcuts, source
[`examples/hyprdeck-navigation.conf`](../examples/hyprdeck-navigation.conf) from
your Hyprland configuration. Super alone opens Run. Super+Tab opens Workspaces
and cycles the selection while you hold Super; release Super to focus the
selected window. Super+Shift+Tab cycles backward. Clicking either bar icon
opens the same drawer for search. Escape or an outside click dismisses it.
Keep an existing Super+D launcher binding as a fallback if desired.

### Vexa window status and controls

The clock anchors to the physical center of the top bar. Its neighboring
widgets take the width they need. Vexa shows configured long-running apps
after the Apps trigger. Click a persistent app icon to open the same Apps
drawer, or right-click it to focus an existing window. Apps lists running
windows by workspace. Persistent items without a matching window appear in
their own section. The launcher keeps its separate entry.

Select **Daemons** at the top of the Apps drawer, or press Ctrl+Tab, to view
a snapshot of the local system manager and the current user's manager.
Both scopes report their own availability. Use **User** or **System** to filter.
Daemons samples visible rows first, then continues across both scopes for up
to 256 services. The initial CPU reading uses a short counter interval.
Up to four further samples over roughly one minute turn these readings into
elapsed-time-weighted CPU and memory averages. The elapsed trend time appears
after the first later sample. Sampling stops at one minute or when you leave
Daemons. Refresh starts a new snapshot and trend.

Activate a heading to sort, or activate it again to reverse the order. Filters,
sorting, and Reset use the measurements already collected. The User and System
summaries show CPU and memory coverage against each inventory. An ellipsis marks
a pending reading, a dash marks unavailable or unsampled data, and a zero
reading appears as a number. An ended or replaced invocation is marked Ended.
Click a service row or press Enter to expand its details directly beneath it.
Opening another row replaces the expansion. The service CPU percentage is
measured against one logical core. Up to six visible processes are listed by
name and PID, with resident memory and lifetime CPU time where space permits.
Process values are snapshots taken on expansion.
A compatibility snapshot may show service names without details. The drawer
uses the current login's permissions and reads no command lines, environment
values or logs.

Use Tab and Shift+Tab to move between controls, arrows or Page Up and Page Down
to move through the list, Enter to expand a row or activate a control, and Escape
to close. Bind `hyprdeck --drawer toggle-daemons` in Hyprland to open or close it
from the keyboard without assigning a default global shortcut. A custom theme
can include the `workspace_drawer` module for the two tabs. The old `daemons`
module ID remains available for custom layouts.

Hover over the square at the far left of the bottom panel to see the
focused window’s mode without taking focus. Click it to select tiling, floating, fullscreen, or a split direction.
The control distinguishes a visible two-window split from a direction
selected for the next tiled window in more complex layouts.

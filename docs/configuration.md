# Configuration

HyprDeck reads one TOML file at `$XDG_CONFIG_HOME/hypr/hyprdeck.toml`. If `XDG_CONFIG_HOME` is unset, it reads `$HOME/.config/hypr/hyprdeck.toml`. The file must set `theme`; missing or invalid module tables fall back to that module's defaults (with a warning for invalid tables).

```toml
theme = "win7"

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
negative timeouts use `default_timeout_ms`.

## Module tables

| Module | Fields and defaults |
| --- | --- |
| `calendar` | `system = "gregorian"` (`gregorian`, `discordian`, `custom`); `show_week_numbers = false`; `first_day = "monday"`; optional `date_format` for Gregorian/custom output |
| `clock` | `format = "%H:%M"`; optional `secondary_timezone` |
| `favorites` | `entries = []`; optional `icon_size`; `show_running_indicator = true` |
| `hyprcube` | `command = "hyprcube"`; `icon = "start-here"`; launches HyprCube directly without a popup |
| `lunar` | `show_label = false`; `body = "luna"`; `locale = "en"`; `render_mode = "canvas"` (`canvas`, `icons`, `emoji`, `ascii`); `display = "icon"` (`icon`, `verbose`); optional `latitude`, `longitude`, `observer_name` for the [local sky chart](modules.md#lunar-sky-chart) |
| `menu_button` | `label = ">>"`; `icon = ""`; `action` defaults to the command in Hyprland's `$menu` variable, with `wofi --show drun` as a fallback |
| `network` | `display = "icon"`; optional `interface`; `poll_secs = 5` |
| `power` | `[modules.power.commands]` with `shutdown`, `reboot`, `logout`, `lock`, `suspend` command strings |
| `shell` | required `command`; `interval_secs = 5`; `max_chars = 64`; `timeout_secs = 5` |
| `sound` | `display = "icon"`; `backend = "auto"` (`auto`, `pipewire`, `pulseaudio`, `alsa`); `poll_interval_ms = 500`; `volume_step = 5`; `show_pavucontrol = true`; `show_mixer = false`; `show_input = true`; `show_applications = true`; `max_applications = 6` |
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

Classic GNOME includes a white exclamation mark near the right end of the top
bar. The mark itself gently pulses cyan when history has cards and stays
white when the drawer is empty. With `HYPRDECK_REDUCED_MOTION` set, the cyan
mark stays steady. Click the mark to toggle the midnight-blue drawer on
that display, or press Escape to close it without dismissing any entries.

The drawer keeps up to 256 recent cards. Toast timeouts and an application's
`CloseNotification` close the toast only; explicitly dismissing a drawer
card removes it from history too. The drawer runs along the right edge
between the bars. Toasts and drawer cards use the same app icon, typography,
and local received time. Older saved cards without a time remain blank.
Application notifications have cyan borders and local agent reload receipts
have orange borders and warm background shades. Hover over the header × to preview with red borders
which cards it will clear. Click × to clear them. Click a card to show all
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
history is available only for notifications HyprDeck receives.

### Quick Controls drawer

The Classic GNOME top bar groups Sound, Network, and Power under one
hamburger icon at the right edge, immediately after the alert mark. Read the default interface and address, adjust or mute the
master output, or use the compact power buttons without expanding a card.
Click a section title to reveal its detailed view. **Unlock** collapses the
sections so you can drag a heading to change its order. The order is saved
locally and the drawer always opens locked. Use the hamburger or Escape to
close it. Existing `[modules.sound]`, `[modules.network]`, and
`[modules.power]` settings carry into the drawer. Other layouts can opt in by
replacing those top-panel modules with `quick_controls`.

Only one side drawer is open at a time, even across monitors. A different
drawer trigger replaces it; clicking the same trigger, the bar away from
its triggers, or the desktop closes it. The first click on the desktop or
an application dismisses the drawer, without also clicking through.

### SpaceTime Details

Classic GNOME keeps the Moon indicator, cyan clock, and date as three top-bar
widgets. The Earth Moon icon is cyan above the configured observer’s horizon
and dark gray below. Click any one to toggle the same right-edge drawer. Its sections are
Clock, Calendar, Luna, and Sol, in that order. The clock pairs a cyan digital
readout on the left with an analog dial on the right.

The calendar shows the month in the center and the year on the right.
The calendar opens compact from any of the three widgets. Click Calendar to
expand day details, then select a date to see its holidays. Click month (or
season) to pick it from a list. Click year to scroll the available years or
type an exact year and press Enter. In the expanded view, click the Calendar
label to switch between Gregorian and Discordian. The Discordian
view uses five seasons and a five-day week; a cyan outline marks its holydays.
The holiday list includes the standard nationwide
[U.S. federal holidays](https://www.opm.gov/policy-data-oversight/pay-leave/federal-holidays/)
and the canonical [Discordian holydays](https://www.principiadiscordia.com/book/41.php).
Both views mark holidays in cyan: an outline for Discordian holydays and a dot
for federal holidays. The calendar and sky menus overlay the cards without
moving the surrounding content.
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

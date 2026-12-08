# Private view-only preview

HyprDeck's companion preview serves moving images to a browser on the same
computer. It does not relay keyboard or mouse input. Nothing starts
automatically, and no monitor is captured or opened as a fallback.

To try a generated pattern without sharing anything:

```sh
python3 tools/hyprdeck-workspace-view.py --source test-pattern
```

To select a single window yourself:

```sh
python3 tools/hyprdeck-workspace-view.py --source window
```

Open the link printed in the terminal in your local browser. Don't paste it
into chat or send it to someone else: anyone on the same computer with the
link can view until the preview stops. Use Ctrl+C in the terminal to stop it,
or let it expire after five minutes. Use `--seconds` to set a different
timeout, up to 15 minutes. Reloading the tab requires reopening the original
link. The link grants viewing only.

The script requires Python PyGObject and GStreamer. Real window sharing
also requires the GStreamer PipeWire source plugin, a working XDG
ScreenCast portal, and a portal backend that confirms the returned source
is precisely one selected window. If any of these are unavailable or if the
picker is cancelled, no local preview is started. Closing the selected
window leaves no valid source; the viewer hides its last frame if no new
frame arrives. The script does not save a selection or request control.

## Isolated virtual workspace

On Xena's Ubuntu release, Weston 16 and the missing GStreamer plugin can
be unpacked without a system install. Run this with your normal user
from a newly created private directory; use the configured, trusted APT
repositories:

```sh
umask 077
work=$(mktemp -d)
(cd "$work" && apt-get download weston libweston-16-0 gstreamer1.0-pipewire)
bundle="${XDG_DATA_HOME:-$HOME/.local/share}/hyprdeck/virtual-runtime"
mkdir -p "$bundle"
for package in "$work"/*.deb; do dpkg-deb -x "$package" "$bundle"; done
```

Then start a demo or one trusted application:

```sh
python3 tools/hyprdeck-workspace-view.py --source virtual-workspace
python3 tools/hyprdeck-workspace-view.py --source virtual-workspace --app /usr/bin/kdialog --msgbox "Isolated"
```

The previewed workspace is a new disposable Weston session, not one of
your existing Hyprland workspaces. It has no host desktop, clipboard,
GPU, network, user profile, or input devices. It runs its own PipeWire
instance and exports only JPEG frames from its single virtual output
over an inherited pipe. Virtual preview closes after five seconds
without a frame request once viewing has started, or at the selected
time limit. Closing the application also ends the preview. To use a
different trusted bundle, pass `--dependency-root` before `--app`.

This requires Bubblewrap, PipeWire, WirePlumber, Python GI, and the
standard GStreamer image elements in addition to the local bundle.
The current bundle layout is for Xena's amd64 Ubuntu packages.
An opt-in end-to-end test exercises the actual virtual compositor,
using the bundle path in `HYPRDECK_TEST_VIRTUAL_DEPS`.

## Boundaries

- The generated preview can be tested without the physical desktop:
  `python3 -m unittest discover -s tools -p test_hyprdeck_workspace_view.py`.
- The preview does not stream an existing physical workspace, bind a LAN
  listener, or support Chromecast. Existing-workspace capture needs a
  verified source that cannot switch to unrelated private workspaces.
- A future remote viewer should require a separate explicit sharing action,
  use a scoped transport, and keep view grants separate from input grants.

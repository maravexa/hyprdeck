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

## Boundaries

- The generated preview can be tested without the physical desktop:
  `python3 -m unittest discover -s tools -p test_hyprdeck_workspace_view.py`.
- This first step does not stream a full or virtual workspace, bind a LAN
  listener, or support Chromecast. Whole-workspace capture needs a verified
  source pinned to an isolated output, not a monitor that can switch to
  unrelated private workspaces.
- A future remote viewer should require a separate explicit sharing action,
  use a scoped transport, and keep view grants separate from input grants.

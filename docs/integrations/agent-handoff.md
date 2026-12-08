# HyprDeck agent handoff

Status: session authority, the supervised local adapter pipe and the
noninteractive cue renderer are implemented and tested in isolation. The panel
event loop now routes the separate Stop surface directly to the broker and
uses an explicitly empty input region for the decoration. The overlay remains
dormant: a production button-to-adapter activation path, reviewed app
adapter and native physical click test are not yet present. No user input is captured or injected. The existing [FestQuest verification workflow][qa]
can already pair a real game response with the selected compositor window.

## What the user sees

- Orange frame around the controlled window, an orange cursor cue during
  absolute pointer actions, and orange fill on the target workspace square.
- A small circle on the window shows the agent avatar or initials; the
  panel also names the agent so color is never the only signal.
- A Stop button stays available on the panel, even when the target is
  fullscreen, paused, covered or on another workspace. Stop returns control
  without closing the application or waiting for the agent.

Use the compositor's logical coordinates plus each output's scale and origin.
Place frame and badge on a separate layer with an explicit **empty** Wayland
input region and no keyboard focus. Do not change the global cursor theme
or border colors. Hide decoration if the target is covered or unavailable;
keep the control and status in the panel. For captured relative motion, show
a capture indicator by the badge rather than a stale cursor position. Reuse the
existing workspace renderer and use agent initials if no trusted avatar exists.

## Authority and Stop

Start from the user's requested troubleshooting and one exact live window.
The read-only grant helper samples the active Hyprland window twice, checks
the exact native application ID and reviewed packaged executable, and pins
its process birth and compositor socket identity. Its 20-second proposal is
consumed on approval and rejects a fresh observation of any different target.
It is not a compositor focus lock or a live authorization entry point.
Bind the grant to compositor instance, window, PID and process start time.
Only a trusted, current compositor observation may authorize a dispatch.
Moving the window updates the cue; reusing a window address or PID never
inherits control. The writer is revoked on focus loss and does not regain access
when focus returns. A new local handoff creates a new process and generation.
The panel must reconcile fresh observations independently of the controller;
session closure, target loss or expiry revoke the writer.

The local input broker and the panel must share the same authority. Stop
must invalidate the grant first, cancel queued operations, release held virtual
buttons or keys, and terminate only the per-handoff input writer if it does not
exit. An effect already delivered cannot be undone. Do not kill the app, the
compositor, or other agent work. A stalled model, blocked UI adapter or lost
connection must not block the Stop path. Do not expose a network listener,
global input stream or generic command-execution interface. The broker accepts
at most one pending named-action handle. It uses private pipes, requires the
trusted adapter to acknowledge the matching handle after verifying the effect,
and does not retry unacknowledged actions. Adapter qualification must rule out
forking privileged children and holding global input.

## Semantic actions

Use the task-facing shape `inspect → invoke → wait/assert`. Identify named
controls in a uniquely bound accessibility subtree (such as AT-SPI), or use a
registered app-specific adapter with explicit action names. Offer only actions
the control exposes; expire handles when the window, UI tree or handoff changes.
Do not claim an unbound or inaccessible app supports semantic interaction. For
example, Godot's title-menu controls can be exposed through AccessKit, but a
successful Continue action does not prove the 3D camera works. For FestQuest
retain the independent motion receipt and actual native F5 launch check.

## Live acceptance gates

1. Start a test handoff on Xena. Orange target, workspace and pointer cues
   agree; avatar or initials identify the correct agent. Move the window
   between outputs and check alignment and scaling. The frame and avatar never
   consume a click, and no desktop theme changes.
2. Run a named test action in a real app and assert its outcome inside the app.
   Refuse ambiguous same-process windows, staleness and focus drift.
3. With a busy input worker and a queued action, press Stop. No new input
   reaches the app, held input is released, and all cues disappear. The app
   stays open. Verify an old request cannot resume, drive or stop a new session.
4. Verify timeout, target disappearance, compositor restart and connection
   loss. No stale cue or control survives. Run the normal FestQuest F5 and
   Rochester mouse exercise, with no user-operated test step.

[qa]: ../development.md#festquest-rochester-mouse-checks

## Disposable GUI proof

With the private background launcher available, build and run the actual GTK
named-action and stalled-writer fixture:

```sh
cargo build -p hyprdeck-core --example visible-handoff-fixture
tools/test-visible-handoff target/debug/examples/visible-handoff-fixture
```

The fixture uses a named AT-SPI click bound to the actual GTK app process and
asserts the corresponding signal within the mapped Wayland app. A second
request deliberately stalls the adapter; local Stop must invalidate the grant,
reap the adapter, and not close GTK. This tests process supervision on an actual
disposable graphical app. It does not test a physical press on the Stop surface,
compositor focus reconciliation, or the normal user desktop.

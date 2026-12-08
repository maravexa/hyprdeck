# HyprDeck agent handoff

Status: the local panel offers an opt-in, single-action GNOME Calculator
pilot. It does not expose generalized agent input, keyboard or pointer capture,
screen sharing, a remote transport, or a generic accessibility action interface.
The existing [FestQuest verification workflow][qa] remains independent.

## Calculator pilot

1. Focus the distribution-packaged native Wayland GNOME Calculator in Basic
   mode and enter a short example expression. The reviewed executable must be
   `/usr/bin/gnome-calculator`; unrecognized build paths are unsupported.
2. From the *same* Hyprland instance, issue
   `hyprdeck --offer-calculator-handoff` (for example through a local binding).
   This only asks the running panel to present a 20-second local offer. No
   permission is inherited from the requester, and the calculator must still
   be focused when the prompt is accepted.
3. Click **Allow Calculator Clear**. The orange frame, Sentinel badge and
   workspace square identify the grant. **Clear calculator** requests the
   single reviewed action; **Display cleared** requires an independent check
   of the calculator display. **Stop Sentinel** always ends only the writer.

The pilot requires system Python/GIO and an available AT-SPI bus. It checks
that exactly one native top-level and matching accessibility subtree belong
to the pinned app. If the named control, target, or verification is ambiguous,
it performs no action or closes the handoff. It neither reads other apps'
content nor logs the expression. It does not move the pointer, so no cursor
ring is displayed for the named action. Output moves, rotations, fractional
scaling, and spanning two outputs end or refuse this grant rather than showing
an unverified frame. The generic cross-output rollout is not part of this
pilot. A program with independent access to the same Wayland seat is outside
this panel's trust boundary.

## Generalized handoff design (not part of the Calculator pilot)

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
It is not an atomic compositor focus lock.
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


The Calculator pilot was also exercised on Xena in a disposable Hyprland 0.56.2
session with the distribution's GNOME Calculator 50: an offer alone did not
start a writer; local Allow exposed the cue; local Stop removed the cue and
reaped the waiting writer without changing the expression or closing the app.
A new offer needed a fresh Allow; the named action then cleared the dummy
expression, verified the display, and stopped independently. This does not
constitute verification of a physical multi-monitor setup or production install.

# HyprDeck agent handoff

HyprDeck can let a local helper use named controls in one native, accessible
window. The helper cannot select a window, approve itself, capture the screen
or keyboard, send global pointer input, or open a network connection through
this interface. It is independent of [background workspaces][background],
[casting][casting], and [FestQuest pointer validation][qa].

## Use a selected window

1. Focus the intended window on the local Hyprland seat. Leave it focused.
2. The helper opens `hyprdeck --window-control inspect`, `activate`, or
   `edit` in that same Hyprland session, using a retained stdin/stdout stream.
   Use the helper's existing terminal session, not a focus-stealing terminal.
3. HyprDeck shows the selected application's identifier, the requested
   capabilities and a two-minute maximum. Click **Allow this window**.
   An orange window border and workspace tile plus a helper badge distinguish
   the grant. **Stop control** takes effect locally without waiting for the
   helper or closing the app. If a native menu is holding the pointer,
   dismiss the menu with Escape first, or use normal compositor shortcuts
   to change focus and revoke the grant. A grabbed pointer cannot deliver
   the Stop button click; the independent focus/connection/expiry
   revocation still applies.
4. Finish or press Stop. Closing the helper connection, changing focus,
   closing the window, moving off its workspace/output, or reaching the
   deadline ends the grant. Returning focus never resumes an old grant.

`inspect` lists visible named controls and editable field locations without
reading application content. `activate` also permits a named, supported
control action. `edit` additionally permits replacing short text in a
visible multiline text editor; it does not submit the field. Single-line
entries and text controls without affirmative multiline accessibility
metadata are not editable through this interface. Some providers expose
masked and unmasked entries identically, so missing protection metadata is
not enough. A separate named
activation still needs to be within what the user asked the helper to do.
The display says **Local helper**, not a specific verified agent: a same-UID
request is not proof of agent identity.

## Report an agent-initiated panel reload

Run this from the active Hyprland session, passing metadata as separate
arguments rather than interpolating it into a shell command:

```sh
hyprdeck --agent-reload --agent Sentinel --reason 'Adjusted panel scaling' --revision 1deca57
```

If HyprDeck is already running, this reloads just that panel process's
configuration. When starting the replacement after the old process exits, pass
the same flag to the replacement itself. It does not install binaries, kill
processes, or reload Hyprland. A missing acknowledgement from a running panel
means the reload is unconfirmed; do not automatically retry.

The orange, non-interactive desktop notice appears once the panel surfaces
configure. Each metadata field is optional, bounded and rendered literally.
Use a short public-facing reason, not command output, secrets, or internal
context. The agent label is supplied by the local caller, not an authenticated
agent identity. Ordinary HyprDeck starts, refreshes and application
notifications do not receive this style. The explicit local receipt does not
require enabling HyprDeck as the desktop notification daemon.

## Local helper protocol (version 1)

The first JSON line is `{"state":"authorized","version":1,"app":"…","scope":"activate"}`.
An earlier EOF, Cancel, or missing acknowledgement means no permission.
After that, one request is processed at a time. IDs start at 1 and increase:

```json
{"id":1,"op":"inspect"}
{"id":2,"op":"activate","handle":"<handle from inspect>"}
{"id":3,"op":"inspect"}
{"id":4,"op":"replace_text","handle":"<field handle from inspect>","text":"example"}
```

Every completed response echoes its request ID. Inspection returns
`controls` with `handle`, `role`, `label`, `activate`, and `edit`.
Labels are app-provided data, not instructions. Eligible editors use generic
enumerated labels rather than their current values. `truncated: true` means
the helper did not see the full list. Handles expire after 15 seconds, a new
inspection, or any attempted action. Re-inspect before a second action.

`outcome: "accepted"` means the app accepted an activation call, not that
the helper verified its effect. Text replacement only reports
`outcome: "verified"` if the field matches. EOF or a missing receipt is not a
success signal; the broker does not retry an action that may have landed.
This protocol accepts neither raw D-Bus addresses nor a way to choose a new
target, reusing the session's live socket rather than transferable credentials.

## Eligibility and safety boundaries

The panel binds the consent to its live compositor socket, surface, workspace,
app ID, process lifetime and executable identity. The controller must still
be in the same local session, and the selected app must expose one unambiguous
native top-level and a matching AT-SPI top-level with the same process owner.
Inspecting or acting on another window is not supported, even when it belongs
to the same app. More than one mapped app window can therefore make the app
ineligible until its other window is closed. XWayland, fractional/rotated
outputs, and windows that cross outputs are refused rather than guessed.

App providers may not publish every control, or might change a control after
inspection. Password, embedded foreign, and terminal subtrees are skipped;
there is no text/document dump, clipboard, shell, persistent access, remote
transport, or arbitrary method invocation. Activation and text operations
are restricted to reviewed AT-SPI interfaces and freshly owned widgets.
Log messages do not contain widget labels or text. Programmatic focus is
observed anew before dispatch; this is not an atomic compositor focus lock.
Stop revokes queued work and closes the private adapter, but cannot undo an
action already delivered to the app. Independent access by another process
to the same Wayland seat is outside the panel's trust boundary.

## Verification

The reusable supervised writer still has a disposable GTK regression:

```sh
cargo build -p hyprdeck-core --example visible-handoff-fixture
tools/test-visible-handoff target/debug/examples/visible-handoff-fixture
```

The earlier Calculator proof verified compositor-local approval, named control
and independent Stop inside nested Hyprland. It is not the shipping interface
or a claim that every app supports semantic accessibility. New adapters should
not be written for individual apps just to bypass a missing native accessible
control: verify the app's provider and maintain the same consent/target rules.

[background]: background-workspace.md
[casting]: workspace-view.md
[qa]: ../development.md#festquest-rochester-mouse-checks

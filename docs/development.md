# Development

## Prerequisites

HyprDeck builds on Linux. Install Rust 1.89.0 or newer (the CI MSRV is 1.89.0)
with the `rustfmt` and `clippy` components. The native build dependencies used
by CI on Debian/Ubuntu are:

```sh
sudo apt-get install libwayland-dev libwayland-client0 libxkbcommon-dev pkg-config
```

Source builds and all workspace crates require Rust 1.89.0 or newer, including
`hyprdeck-config` consumers. If the distribution compiler is older, use a
compatible Rust toolchain before building; prebuilt binaries do not require
a Rust compiler. This does not change the native runtime dependencies.

Equivalent development packages are required on other distributions. The
application uses Wayland client, XKB, and layer-shell APIs; a normal build and
unit-test run do not require a live compositor.

## Cargo commands

Run these at the workspace root:

```sh
cargo check --workspace
cargo build --workspace
cargo build --workspace --release
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace --all-targets
cargo test --workspace --doc
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps
npx --yes markdownlint-cli2@0.23.2 "**/*.md" "#target"
```

To focus on a package, use `-p`, for example:

```sh
cargo test -p hyprdeck-core
cargo test -p hyprdeck-modules
cargo test -p hyprdeck --test version
```

The workspace tests cover core configuration, state, layout, rendering helpers,
IPC parsing and command handling, module behaviour, style resolution, and the
binary's version flags. They do not exercise a real Wayland compositor,
layer-shell negotiation, input delivery, or a live Hyprland socket.

CI also uses Lychee in offline mode to validate local Markdown links and
fragments. If `lychee` is installed locally, run:

```sh
lychee --offline --include-fragments --root-dir "$PWD" './**/*.md'
```

## Isolated notification D-Bus regression

```sh
cargo test -p hyprdeck --test notification_dbus --locked
```

This requires `dbus-run-session` and `gdbus` (`dbus-daemon` and `libglib2.0-bin`
on Debian/Ubuntu) and launches a private bus, a production
notification-service bridge, and a separate client connection. It verifies
capabilities, server information, notification creation and replacement,
actions, compound image hints, timeout values, invalid signatures, and close
requests over the real wire protocol. An independent GLib client verifies external
wire compatibility, and a second service must fail to claim the occupied name.
It does not connect to the desktop bus or start Wayland. Run the normal wrapper; the ignored child test is reserved
for that wrapper's isolated subprocess.

The workspace uses zbus 6 for the service, wire values, names and derives; do not
reintroduce the unmaintained standalone zvariant family or mixed derive pins.
Its Rust 1.89 requirement matches the workspace minimum. The explicit Tokio,
service, proxy and tracing features preserve the async runtime and diagnostic
behavior. The `unixexec` feature retains the transport accepted by zbus 5; the
separate default runtime and the new `ibus` transport remain disabled.
Run this regression on the minimum compiler as well as the development compiler
when changing that dependency. It does not establish notification rendering,
click handling, signal support, or live compositor acceptance.

## Renderer migration checks

The text tests use a bundled, licensed DejaVu Sans font so metrics and pixels
can be compared independently of host fonts. The fixtures cover Latin text,
ligatures, Arabic, combining marks, missing-glyph fallback, alignment, empty
text, wrapping and ellipsis. They do not validate every installed font or CJK
font fallback. PNG and palette-PNG fixtures plus PNG/BMP-backed ICO fixtures
check decoding and alpha handling.

The generic fallback families remain Fira Sans, Fira Mono and DejaVu Serif.
Named theme fonts, manual alignment, popup scale and configuration are unchanged.
The HarfRust/Swash migration can still change font matching and anti-aliasing;
fixed-font comparisons found unchanged measured widths and ink bounds, with
small rasterization differences. A live Hyprland comparison is still required.

## Logging

The binary uses `tracing`. By default it enables `hyprdeck=info` and
`hyprdeck_core=info`. Set `RUST_LOG` to make either target more verbose:

```sh
RUST_LOG=hyprdeck=debug,hyprdeck_core=trace cargo run -p hyprdeck
```

## Live Hyprland smoke test

A live run must be started from a Hyprland Wayland session. It needs a valid
`WAYLAND_DISPLAY`, Hyprland's `XDG_RUNTIME_DIR` and
`HYPRLAND_INSTANCE_SIGNATURE`, and a configuration file at
`$XDG_CONFIG_HOME/hypr/hyprdeck.toml` (or
`~/.config/hypr/hyprdeck.toml`). The configuration selects a loadable theme.

```sh
cargo run -p hyprdeck
```

Confirm that panels appear on the intended outputs, module updates react to
workspace/window changes, and panel/pop-up input works. Then test monitor
hot-plug if available. This is a manual smoke test: CI cannot validate it on
its headless Ubuntu runners, and no hot reload exists, so restart the process
after changing configuration or theme files.

For project workflow and mandatory pull-request checks, see
[Contributing](../CONTRIBUTING.md).

### Scoped validation on Hyprland

From a local terminal, run `cargo run -p hyprdeck-core --example observe-target -- observe PID EXACT_APP_ID SECONDS`.
Select only the intended local process and app ID. The test runner or operator must deliberately start each run.
The observer prints a start notice and stops on Ctrl-C, target loss, ambiguous windows, or timeout (1–60 seconds).
It does not install a daemon, grant permissions, synthesize input, record screenshots, or read keystrokes.
It requests compositor clients, active window and monitors internally; only the selected window's
focus, workspace ID/visibility, fullscreen, backend and output scale are emitted. It creates no files.
Keep stdout on the terminal, or set `umask 077` before saving a receipt. Never publish raw desktop logs.

**A focused window is not proof the mouse works.** For diagnosis, correlate an independently
observed application outcome from the same run, not an inferred result from compositor focus.
The offline `correlate` subcommand accepts one JSON pair on stdin: an unmodified observer sample
and an adapter receipt with `schema: 1`, the same random `session`, `pid`, Linux process
`start_ticks`, and one `outcome` (`camera_moved`, `map_opened`, `map_closed`, `focus_released`,
or `capture_acquired`). An adapter must bind its source to that game process and observe the
outcome after the session starts. This is correlation, not attestation. No adapter or input
driver is automatically enabled; a missing receipt is not a pass. Native versus editor-embedded
operation and real versus synthetic input must be recorded by the test runner separately.

#### FestQuest Rochester mouse checks

Use a receipt-enabled FestQuest debug build and its one-shot local QA arm for the **ordinary F5** launch.
Generate a fresh 32-character lowercase hex nonce (for example, `openssl rand -hex 16`), and use that same nonce for
the arm and observer. The arm is explicit: neither the observer nor adapter enables game logging.
Start the observer after the game window maps, using the game's PID and exact compositor app ID (not the editor's).
With `umask 077`, redirect the observer JSONL into a new, private file:

```sh
cargo run -p hyprdeck-core --example observe-target -- observe "$PID" "$APP_ID" 30 "$NONCE" > "$RUN/desktop.jsonl"
```

Reproduce the mouse issue or drive the intended validation scenario while the observer is active.
Copy only the `FQ_POINTER_RECEIPT ` lines for **this nonce** into a second owner-only file, in
their original order, including the app's boot record. Run:

```sh
python3 tools/festquest-pointer-receipt.py "$RUN/desktop.jsonl" "$RUN/game.jsonl"
```

The tool rejects a different PID, Linux process start, nonce, or mixed app boot. It compares only complete
Rochester count intervals inside the desktop observation window, rejecting clock discontinuities and
missing samples. A positive result means **the game reports camera motion during that window**; it
does not attest who moved it or whether the mouse continued working outside that interval. A zero
without a documented motion attempt is inconclusive. Saves, raw desktop state, and arbitrary app logs are not part of the output.

For pointer regressions, start with **the same live F5 action**, not a separately
launched binary or a saved editor setting. A floating preview can still be
embedded: verify the game child command line for `--wid` as a Boolean only and
verify that Hyprland attributes the actual play window to that child PID. A
floating preview owned by the editor is **not** a standalone pass. Godot can
strip engine arguments before exposing them to scripts, so absence of the
in-app embed hint is not proof. Record the actual compositor backend, load
Rochester through Continue, test sustained camera motion, then repeat after
focus returns. Keep the embedded failure and standalone result distinct.

Add `--require-native-wayland` to the adapter for a native regression gate.
This checks the backend on both ends and retains the exact process/window
identity join. It does not replace recording the actual F5 child flags or
the operator's known motion attempts.

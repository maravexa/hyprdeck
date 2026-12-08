# Private background workspace

Use this mode for new, trusted Wayland applications that should not appear on
any physical monitor. It starts an independent software-rendered virtual KWin
compositor and a session D-Bus on demand; it does not start Plasma or change
Hyprland, your current workspace, shortcuts, focus, or clipboard. A headless
output in the active Hyprland compositor would still share its input seat.

## Run

From the HyprDeck checkout:

```sh
tools/hyprdeck-background -- /usr/bin/zenity --info --text="Offscreen" --timeout=3
```

Or install just the launcher and its companion, without a desktop restart:

```sh
install -Dm755 tools/hyprdeck-background ~/.local/bin/hyprdeck-background
install -Dm644 tools/hyprdeck-background-action.py ~/.local/bin/hyprdeck-background-action.py
```

The launcher requires Linux with working unprivileged Bubblewrap namespaces,
an installed KWin Wayland binary with the virtual backend, D-Bus and
`wayland-info`. Native Wayland only; there is no fallback to the active
display, even if launch fails. Each invocation has a private temporary home,
private network namespace, no host input or GPU devices, and no mounted
project or profile. Do not use this mode for untrusted software. Close the app
or stop the foreground launcher to end the session. No daemon remains running
by default.

## Drive a test

Run both the target app and its test driver under a **single** invocation.
From that private session, the test driver can invoke a named accessibility
action on an app that supports AT-SPI:

```sh
/usr/bin/python3 /opt/hyprdeck/background-action.py \
    --window "Example title" --control "Run simulation" --action Click
```

The helper requires Python GObject and an AT-SPI bus/runtime. Window, control
and action names are exact and case-sensitive. A missing or ambiguous target
fails closed. A successful action means the app accepted the request; the
test driver must separately assert the intended result. Tools do not inject
keyboard or mouse events. To exercise the complete path with the disposable
GTK 3 fixture, run `tools/test-hyprdeck-background` from the checkout.

This first mode does not open existing windows, use signed-in profiles,
capture an output, stream to other devices, or run apps that require a real
GPU. Use visible handoff for a bug tied to an existing desktop window.

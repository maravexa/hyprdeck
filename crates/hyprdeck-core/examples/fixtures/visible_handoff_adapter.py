"""Fixture-only adapter for one action on one isolated Gtk button."""
import os
import sys
import time

from gi.repository import Gio, GLib

assert os.environ["WAYLAND_DISPLAY"] == "hyprdeck-background"
assert not os.environ.get("DISPLAY")
BASE = "org.a11y.atspi"
DBUS = "org.freedesktop.DBus"
TARGET = int(os.environ["HYPRDECK_FIXTURE_PID"])

def call(bus, node, iface, method, signature=None, values=()):
    return bus.call_sync(
        node[0], node[1], iface, method,
        GLib.Variant(signature, values) if signature else None, None,
        Gio.DBusCallFlags.NONE, 350, None,
    ).unpack()

def children(bus, node):
    return call(bus, node, BASE + ".Accessible", "GetChildren")[0]

def name(bus, node):
    return call(bus, node, DBUS + ".Properties", "Get", "(ss)",
                (BASE + ".Accessible", "Name"))[0]

def invoke():
    session = Gio.bus_get_sync(Gio.BusType.SESSION, None)
    address, = call(session, ("org.a11y.Bus", "/org/a11y/bus"), "org.a11y.Bus", "GetAddress")
    flags = Gio.DBusConnectionFlags.AUTHENTICATION_CLIENT | Gio.DBusConnectionFlags.MESSAGE_BUS_CONNECTION
    bus = Gio.DBusConnection.new_for_address_sync(address, flags, None, None)
    for _ in range(16):
        owned = []
        for app in children(bus, (BASE + ".Registry", "/org/a11y/atspi/accessible/root"))[:16]:
            pid, = call(bus, (DBUS, "/org/freedesktop/DBus"), DBUS,
                        "GetConnectionUnixProcessID", "(s)", (app[0],))
            if pid != TARGET:
                continue
            owned.extend(node for node in children(bus, app)
                         if name(bus, node) == "HyprDeck handoff fixture")
        if len(owned) > 1:
            raise ValueError("ambiguous target")
        if owned:
            matches = [node for node in children(bus, owned[0])
                       if name(bus, node) == "Verify named action"]
            if len(matches) != 1:
                raise ValueError("button not uniquely bound to target")
            actions, = call(bus, matches[0], BASE + ".Action", "GetActions")
            indices = [i for i, row in enumerate(actions) if row[0] == "Click"]
            if len(indices) != 1:
                raise ValueError("Click action unavailable")
            accepted, = call(bus, matches[0], BASE + ".Action", "DoAction", "(i)", (indices[0],))
            if not accepted:
                raise ValueError("GTK rejected named action")
            return
        time.sleep(.06)
    raise ValueError("exact process did not expose the fixture window")

if sys.stdin.buffer.read(8) != (42).to_bytes(8, "little"):
    sys.exit(12)
invoke()
for _ in range(15):
    if os.path.exists(os.environ["HYPRDECK_FIXTURE_RECEIPT"]):
        break
    time.sleep(.025)
else:
    sys.exit(13)
sys.stdout.buffer.write((42).to_bytes(8, "little"))
sys.stdout.buffer.flush()
if sys.stdin.buffer.read(8) == (43).to_bytes(8, "little"):
    with open(os.environ["HYPRDECK_FIXTURE_STALL"], "x", encoding="utf-8") as marker:
        marker.write(str(os.getpid()))
    time.sleep(30)

#!/usr/bin/env python3
"""Invoke exactly one named accessibility action under an exact private window."""
import argparse
from collections import deque
import os
import sys
import time

from gi.repository import Gio, GLib

BASE = "org.a11y.atspi"
ROOT = (BASE + ".Registry", "/org/a11y/atspi/accessible/root")


def call(bus, node, interface, method, signature=None, values=()):
    return bus.call_sync(
        node[0], node[1], interface, method,
        GLib.Variant(signature, values) if signature else None,
        None, Gio.DBusCallFlags.NONE, 400, None,
    ).unpack()


def children(bus, node):
    return call(bus, node, BASE + ".Accessible", "GetChildren")[0]


def name(bus, node):
    return call(bus, node, "org.freedesktop.DBus.Properties", "Get", "(ss)",
                (BASE + ".Accessible", "Name"))[0]


def semantic_action(args):
    if os.environ.get("WAYLAND_DISPLAY") != "hyprdeck-background" or os.environ.get("DISPLAY"):
        raise ValueError("this command requires the private background session")
    session = Gio.bus_get_sync(Gio.BusType.SESSION, None)
    address, = call(session, ("org.a11y.Bus", "/org/a11y/bus"), "org.a11y.Bus", "GetAddress")
    flags = Gio.DBusConnectionFlags.AUTHENTICATION_CLIENT | Gio.DBusConnectionFlags.MESSAGE_BUS_CONNECTION
    bus = Gio.DBusConnection.new_for_address_sync(address, flags, None, None)
    deadline = time.monotonic() + 4
    while time.monotonic() < deadline:
        windows = [node for app in children(bus, ROOT) for node in children(bus, app)
                   if name(bus, node) == args.window]
        if len(windows) > 1:
            raise ValueError("more than one window matches")
        if windows:
            queue = deque(windows)
            seen = set()
            matches = []
            while queue:
                if len(seen) == 128 or time.monotonic() >= deadline:
                    raise ValueError("accessibility search budget exhausted")
                node = tuple(queue.popleft())
                if node in seen:
                    continue
                seen.add(node)
                interfaces, = call(bus, node, BASE + ".Accessible", "GetInterfaces")
                if BASE + ".Action" in interfaces and name(bus, node) == args.control:
                    actions, = call(bus, node, BASE + ".Action", "GetActions")
                    matches.extend((node, i) for i, action in enumerate(actions)
                                   if action[0] == args.action)
                queue.extend(children(bus, node))
            if len(matches) > 1:
                raise ValueError("more than one control matches")
            if matches:
                node, index = matches[0]
                accepted, = call(bus, node, BASE + ".Action", "DoAction", "(i)", (index,))
                if not accepted:
                    raise ValueError("the application rejected the action")
                return
        time.sleep(.08)
    raise ValueError("window/control/action not found")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--window", required=True)
    parser.add_argument("--control", required=True)
    parser.add_argument("--action", required=True)
    try:
        semantic_action(parser.parse_args())
    except (GLib.Error, ValueError) as error:
        print(f"hyprdeck-background-action: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())

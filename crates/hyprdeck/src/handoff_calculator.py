"""Built-in single-purpose GNOME Calculator adapter, not a command/input server."""
import json
import os
import socket
import stat
import sys
import time

from gi.repository import Gio, GLib

AT = "org.a11y.atspi"
DBUS = "org.freedesktop.DBus"
UID = os.getuid()
PATH, DEVICE, INODE, PID, BIRTH, SURFACE, WORKSPACE, PARENT = sys.argv[1:]
DEVICE, INODE, PID, BIRTH, SURFACE, WORKSPACE, PARENT = map(
    int, (DEVICE, INODE, PID, BIRTH, SURFACE, WORKSPACE, PARENT)
)
EXE = "/usr/bin/gnome-calculator"
PARENT_EXE = "/proc/%d/exe" % PARENT
ACTION = (1).to_bytes(8, "little")


def rec():
    if os.getppid() != PARENT:
        raise ValueError("writer lost owning panel")
    process = "/proc/%d" % PID
    if os.stat(process).st_uid != UID:
        raise ValueError("target owner changed")
    s = os.stat(process + "/exe")
    current = os.stat(EXE)
    if (s.st_dev, s.st_ino) != (current.st_dev, current.st_ino) or s.st_uid != 0 or s.st_mode & 0o022:
        raise ValueError("target executable changed")
    if os.readlink(process + "/exe") != os.path.realpath(EXE):
        raise ValueError("target path changed")
    with open(process + "/stat", encoding="ascii") as f:
        if int(f.read().rsplit(")", 1)[1].split()[19]) != BIRTH:
            raise ValueError("target was restarted")
    st = os.lstat(PATH)
    if not stat.S_ISSOCK(st.st_mode) or (st.st_uid, st.st_dev, st.st_ino) != (UID, DEVICE, INODE):
        raise ValueError("compositor socket changed")


def hypr(command):
    chunk = bytearray()
    with socket.socket(socket.AF_UNIX) as channel:
        channel.settimeout(0.12)
        channel.connect(PATH)
        channel.sendall(command)
        channel.shutdown(socket.SHUT_WR)
        while len(chunk) <= 524288:
            data = channel.recv(8192)
            if not data:
                return json.loads(chunk)
            chunk.extend(data)
    raise ValueError("oversized compositor reply")


def verify():
    rec()
    w = hypr(b"j/activewindow")
    if (
        w.get("pid") != PID or w.get("class") != "org.gnome.Calculator"
        or int(w.get("address", "0"), 16) != SURFACE
        or w.get("workspace", {}).get("id") != WORKSPACE
        or w.get("xwayland") or w.get("hidden") or not w.get("mapped")
    ):
        raise ValueError("designated calculator is not the focused native window")
    clients = hypr(b"j/clients")
    if sum(c.get("pid") == PID and c.get("mapped") and not c.get("xwayland")
           for c in clients) != 1:
        raise ValueError("ambiguous native calculator windows")
    rec()


def call(bus, node, iface, method, signature=None, values=()):
    return bus.call_sync(
        node[0], node[1], iface, method,
        GLib.Variant(signature, values) if signature else None, None,
        Gio.DBusCallFlags.NONE, 150, None,
    ).unpack()


def children(bus, node):
    return call(bus, node, AT + ".Accessible", "GetChildren")[0]


def tree(bus, root):
    queue = [root]
    seen = set()
    while queue:
        node = tuple(queue.pop(0))
        if node in seen:
            continue
        if len(seen) >= 160 or node[0] != root[0]:
            raise ValueError("accessibility subtree not bounded to exact app")
        seen.add(node)
        yield node
        queue.extend(children(bus, node))


def prop(bus, node, name):
    return call(bus, node, DBUS + ".Properties", "Get", "(ss)",
                (AT + ".Accessible", name))[0]


def locate():
    session = Gio.bus_get_sync(Gio.BusType.SESSION, None)
    address, = call(session, ("org.a11y.Bus", "/org/a11y/bus"), "org.a11y.Bus", "GetAddress")
    flags = Gio.DBusConnectionFlags.AUTHENTICATION_CLIENT | Gio.DBusConnectionFlags.MESSAGE_BUS_CONNECTION
    bus = Gio.DBusConnection.new_for_address_sync(address, flags, None, None)
    apps = children(bus, (AT + ".Registry", "/org/a11y/atspi/accessible/root"))
    if len(apps) > 48:
        raise ValueError("accessibility desktop exceeds adapter verification budget")
    owned = []
    for app in apps:
        pid, = call(bus, (DBUS, "/org/freedesktop/DBus"), DBUS,
                    "GetConnectionUnixProcessID", "(s)", (app[0],))
        if pid == PID:
            owned.append(app)
    if len(owned) != 1:
        raise ValueError("unable to uniquely bind the calculator AT-SPI app")
    windows = children(bus, owned[0])
    if len(windows) != 1 or windows[0][0] != owned[0][0]:
        raise ValueError("unable to uniquely bind calculator top-level")
    controls, displays = [], []
    for node in tree(bus, tuple(windows[0])):
        interfaces, = call(bus, node, AT + ".Accessible", "GetInterfaces")
        if AT + ".Action" in interfaces and prop(bus, node, "Name") == "C":
            role, = call(bus, node, AT + ".Accessible", "GetRoleName")
            # AT-SPI 2.58 names the GTK4 push-button role "button".
            if role in ("button", "push button"):
                actions, = call(bus, node, AT + ".Action", "GetActions")
                choices = [i for i, a in enumerate(actions) if a[0].lower() == "click"]
                if len(choices) == 1:
                    controls.append((node, choices[0]))
        if AT + ".Text" in interfaces:
            states, = call(bus, node, AT + ".Accessible", "GetState")
            if states and states[0] & (1 << 7):  # ATSPI_STATE_EDITABLE
                displays.append(node)
    if len(controls) != 1 or len(displays) != 1:
        raise ValueError("basic calculator Clear button or display not unique")
    return bus, *controls[0], displays[0]


def clear():
    verify()
    bus, button, index, display = locate()

    def clean():
        count, = call(bus, display, DBUS + ".Properties", "Get", "(ss)",
                      (AT + ".Text", "CharacterCount"))
        if not 0 <= count <= 64:
            raise ValueError("calculator expression exceeds verification budget")
        value, = call(bus, display, AT + ".Text", "GetText", "(ii)", (0, count))
        return value.strip() in ("", "0")

    if clean():
        raise ValueError("no calculator expression to clear")
    verify()
    accepted, = call(bus, button, AT + ".Action", "DoAction", "(i)", (index,))
    if not accepted:
        raise ValueError("calculator rejected named clear action")
    for _ in range(12):
        if clean():
            verify()
            return
        time.sleep(0.025)
    raise ValueError("calculator display did not clear")


try:
    # The binary embeds this adapter; stdin is an anonymous broker-owned pipe.
    if sys.stdin.isatty() or not stat.S_ISFIFO(os.fstat(0).st_mode):
        sys.exit(12)
    if os.path.basename(os.readlink(PARENT_EXE)) != "hyprdeck":
        sys.exit(12)
    if sys.stdin.buffer.read(8) != ACTION:
        sys.exit(12)
    clear()
    sys.stdout.buffer.write(ACTION)
    sys.stdout.buffer.flush()
    # Remain supervised so visible Stop and focus revocation are testable after
    # the sole supported action. Never accept a second action per grant.
    if sys.stdin.buffer.read(1):
        sys.exit(12)
except (ValueError, OSError, GLib.Error):
    sys.exit(12)

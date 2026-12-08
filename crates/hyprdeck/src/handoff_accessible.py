"""Private, scoped AT-SPI worker; not a desktop or D-Bus command server."""
from collections import deque
from dataclasses import dataclass
import json
import os
import secrets
import socket
import stat
import sys
import time
import unicodedata

from gi.repository import Gio, GLib

AT = "org.a11y.atspi"
DBUS = "org.freedesktop.DBus"
ACCESSIBLE = AT + ".Accessible"
ACTION = AT + ".Action"
TEXT = AT + ".Text"
EDITABLE_TEXT = AT + ".EditableText"
REGISTRY = (AT + ".Registry", "/org/a11y/atspi/accessible/root")
BUS = (DBUS, "/org/freedesktop/DBus")
NULL_PATH = "/org/a11y/atspi/null"

MAX_REQUEST = 8192
MAX_REPLY = 16384
MAX_TEXT = 1024
MAX_DESKTOP_APPS = 96
MAX_NODES = 192
MAX_CHILDREN = 48
MAX_CONTROLS = 48
MAX_DEPTH = 20
SNAPSHOT_TTL = 15.0
WORK_BUDGET = 1.8

# Stable AT-SPI wire enums, not localized role or state names.
EDITABLE, FOCUSABLE, MULTI_LINE = 7, 11, 17
SENSITIVE, SHOWING, SINGLE_LINE, STALE, VISIBLE = 24, 25, 26, 27, 30
DEFUNCT, ICONIFIED, MANAGES_DESCENDANTS, READ_ONLY = 6, 15, 31, 43
TOP_LEVEL = {16, 23, 69}  # dialog, frame, window
SKIP_SUBTREE = {40, 60, 78}  # password text, terminal, embedded foreign context
TEXT_ROLES = {61, 79}  # text view, entry
BUTTON_ROLES = {
    7: "checkbox",
    8: "check menu item",
    33: "menu",
    35: "menu item",
    37: "tab",
    43: "button",
    44: "radio button",
    45: "radio menu item",
    62: "toggle button",
    129: "menu button",
    130: "switch",
}
BUTTON_ACTIONS = frozenset(("click", "press", "activate", "toggle"))
MENU_ACTIONS = BUTTON_ACTIONS | {"popup", "show menu", "showmenu"}
# Some bridges also surface protected input hints as accessibility attributes.
PRIVATE_HINTS = ("password", "one-time", "one_time", "credit-card", "cc-", "otp", "pin-code")


class Closed(ValueError):
    """An unverified session must terminate without any detail or partial result."""


def valid_token(value):
    return (
        isinstance(value, str)
        and len(value) == 16
        and value.isascii()
        and all(c.isalnum() or c in "_-" for c in value)
    )


def local_address(address):
    # The AT-SPI bus must not implicitly dial or fall back onto another transport.
    if not isinstance(address, str) or not address.startswith("unix:") or ";" in address:
        raise Closed("non-local accessibility bus")
    return address


def one_connection(address):
    flags = Gio.DBusConnectionFlags.AUTHENTICATION_CLIENT | Gio.DBusConnectionFlags.MESSAGE_BUS_CONNECTION
    return Gio.DBusConnection.new_for_address_sync(local_address(address), flags, None, None)


def hide_controls(value):
    if not isinstance(value, str):
        return ""
    value = " ".join("".join(
        c for c in value[:192] if not unicodedata.category(c).startswith("C")
    ).split())
    return value.encode("utf-8")[:96].decode("utf-8", errors="ignore")


def has(states, flag):
    index, offset = divmod(flag, 32)
    return index < len(states) and bool(states[index] & (1 << offset))


def visible(states):
    return all(has(states, s) for s in (VISIBLE, SHOWING)) and not any(
        has(states, s) for s in (STALE, ICONIFIED, DEFUNCT)
    )


def same_app(ref, unique):
    return (
        len(ref) == 2
        and ref[0] == unique
        and ref[1] != NULL_PATH
    )


@dataclass(frozen=True)
class Control:
    path: tuple
    role: int
    label: str
    action: tuple | None
    edit: bool


class Session:
    def __init__(self, argv):
        (
            self.path, device, inode, pid, birth, surface, workspace, parent,
            self.app_id, exe_device, exe_inode, self.scope,
        ) = argv
        (self.device, self.inode, self.pid, self.birth, self.surface, self.workspace,
         self.parent, self.exe_device, self.exe_inode) = map(int, (
            device, inode, pid, birth, surface, workspace, parent, exe_device, exe_inode,
        ))
        if self.scope not in ("inspect", "activate", "edit") or not self.app_id:
            raise Closed("invalid scope or target")
        self.uid = os.getuid()
        self.a11y = None
        self.root = None
        self.handles = {}
        self.fresh_until = 0.0
        self.deadline = 0.0

    def identity(self):
        if os.getppid() != self.parent:
            raise Closed("writer lost owning panel")
        process = f"/proc/{self.pid}"
        if os.stat(process).st_uid != self.uid:
            raise Closed("target owner changed")
        exe = os.stat(process + "/exe")
        if (exe.st_dev, exe.st_ino) != (self.exe_device, self.exe_inode):
            raise Closed("target executable changed")
        with open(process + "/stat", encoding="ascii") as info:
            if int(info.read().rsplit(")", 1)[1].split()[19]) != self.birth:
                raise Closed("target process changed")
        st = os.lstat(self.path)
        if not stat.S_ISSOCK(st.st_mode) or (st.st_uid, st.st_dev, st.st_ino) != (
            self.uid, self.device, self.inode,
        ):
            raise Closed("compositor identity changed")

    def hypr(self, command):
        chunk = bytearray()
        with socket.socket(socket.AF_UNIX) as connection:
            connection.settimeout(0.12)
            connection.connect(self.path)
            connection.sendall(command)
            connection.shutdown(socket.SHUT_WR)
            while len(chunk) <= 524288 and time.monotonic() < self.deadline:
                part = connection.recv(8192)
                if not part:
                    return json.loads(chunk)
                chunk.extend(part)
        raise Closed("unbounded compositor reply")

    def verify(self):
        self.identity()
        window = self.hypr(b"j/activewindow")
        if (
            window.get("pid") != self.pid or window.get("class") != self.app_id
            or int(window.get("address", "0"), 16) != self.surface
            or window.get("workspace", {}).get("id") != self.workspace
            or window.get("xwayland") is not False or window.get("hidden") is True
            or window.get("mapped") is not True
        ):
            raise Closed("selected target is not focused")
        clients = self.hypr(b"j/clients")
        if sum(c.get("pid") == self.pid and c.get("mapped") is True for c in clients) != 1:
            raise Closed("selected process has ambiguous native windows")
        self.identity()

    def call(self, connection, dest, iface, member, signature=None, values=()):
        remaining_ms = int((self.deadline - time.monotonic()) * 1000)
        if remaining_ms <= 0:
            raise Closed("accessibility budget exhausted")
        return connection.call_sync(
            dest[0], dest[1], iface, member,
            GLib.Variant(signature, values) if signature else None, None,
            Gio.DBusCallFlags.NONE, min(150, remaining_ms), None,
        ).unpack()

    def invoke(self, dest, iface, member, signature=None, values=()):
        return self.call(self.a11y, dest, iface, member, signature, values)[0]

    def prop(self, ref, iface, member):
        return self.invoke(ref, DBUS + ".Properties", "Get", "(ss)", (iface, member))

    def member(self, ref, member, signature=None, values=()):
        return self.invoke(ref, ACCESSIBLE, member, signature, values)

    def all_children(self, node, limit):
        count = self.prop(node, ACCESSIBLE, "ChildCount")
        if not 0 <= count <= limit:
            raise Closed("ambiguous accessibility root")
        result = self.member(node, "GetChildren") if count else []
        if len(result) != count:
            raise Closed("accessibility root changed during observation")
        return result

    def located_root(self):
        if self.a11y is None:
            session = one_connection(os.environ.get("DBUS_SESSION_BUS_ADDRESS", ""))
            address, = self.call(
                session, ("org.a11y.Bus", "/org/a11y/bus"), "org.a11y.Bus", "GetAddress",
            )
            self.a11y = one_connection(address)
        # A newly started accessibility bus can expose its registry before
        # a native toolkit has registered this process. Wait only for zero
        # matches on the initial binding; never wait through ambiguity.
        registration_stop = min(self.deadline - 0.9, time.monotonic() + 0.6)
        while True:
            owned = []
            for app in self.all_children(REGISTRY, MAX_DESKTOP_APPS):
                # Use connection metadata, never query another app's contents.
                if not app[0].startswith(":"):
                    continue
                pid = self.invoke(BUS, DBUS, "GetConnectionUnixProcessID", "(s)", (app[0],))
                if pid == self.pid:
                    owned.append(tuple(app))
            if owned or self.root is not None or time.monotonic() >= registration_stop:
                break
            time.sleep(0.045)
        if len(owned) != 1:
            raise Closed("a single selected AT-SPI app could not be bound")
        app, = owned
        if self.invoke(BUS, DBUS, "GetConnectionUnixUser", "(s)", (app[0],)) != self.uid:
            raise Closed("accessibility owner differs from selected window")
        windows = [tuple(w) for w in self.all_children(app, 2)]
        if len(windows) != 1 or not same_app(windows[0], app[0]):
            raise Closed("selected AT-SPI toplevel is ambiguous")
        root, = windows
        if self.member(root, "GetRole") not in TOP_LEVEL or not visible(self.member(root, "GetState")):
            raise Closed("selected AT-SPI toplevel is not visible")
        if self.root is not None and self.root != root:
            raise Closed("selected AT-SPI window was replaced")
        self.root = root
        return root

    def tree_children(self, ref, remaining):
        count = self.prop(ref, ACCESSIBLE, "ChildCount")
        if count <= 0 or remaining <= 0:
            return [], count > 0
        limit = min(MAX_CHILDREN, remaining)
        if count > limit:
            refs = [
                self.member(ref, "GetChildAtIndex", "(i)", (i,))
                for i in range(limit)
            ]
            return refs, True
        refs = self.member(ref, "GetChildren")
        return refs[:limit], len(refs) != count

    def controls_for(self, path, role, states):
        if not has(states, SENSITIVE) or role not in BUTTON_ROLES and role not in TEXT_ROLES:
            return None
        ref = path[-1]
        interfaces = self.member(ref, "GetInterfaces")
        # Never ask the Accessible Name of an input field: some bridges derive it
        # from the entered contents. Never publish Text, Value, or descriptions.
        if role in TEXT_ROLES:
            # Masked GtkEntry and normal GtkEntry can publish the same
            # generic AT-SPI role and attributes. Never probe their values
            # or assume missing protection metadata means ordinary text.
            # Only a provider's affirmative multi-line editor state is
            # supported, and conflicting state always refuses the widget.
            if (not has(states, MULTI_LINE) or has(states, SINGLE_LINE)
                    or not has(states, EDITABLE) or not has(states, FOCUSABLE)
                    or has(states, READ_ONLY) or TEXT not in interfaces
                    or EDITABLE_TEXT not in interfaces):
                return None
            hints = self.member(ref, "GetAttributes")
            for key, val in hints.items():
                if key.lower() in {"type", "autocomplete", "input-type", "text-input-type", "class"}:
                    if any(hint in val[:96].lower() for hint in PRIVATE_HINTS):
                        return None
            return Control(path, role, "", None, True)
        if has(states, EDITABLE) or ACTION not in interfaces:
            return None
        count = self.prop(ref, ACTION, "NActions")
        if not 1 <= count <= 12:
            return None
        # GetActions may return localized labels (GTK4 does) or omit
        # disabled actions, shifting indexes. Use the indexed canonical name
        # reported for the exact DoAction index instead.
        # Qt marks a menubar submenu as MenuItem and exposes ShowMenu;
        # this still addresses the specific existing control, never a window.
        allowed = MENU_ACTIONS if role in (33, 35, 129) else BUTTON_ACTIONS
        named = []
        for i in range(count):
            name = self.invoke(ref, ACTION, "GetName", "(i)", (i,)).casefold()
            if name in allowed:
                named.append((i, name))
        if len(named) != 1:
            return None
        label = hide_controls(self.prop(ref, ACCESSIBLE, "Name"))
        return Control(path, role, label, named[0], False) if label else None

    def inspect(self, root):
        self.handles.clear()
        queue = deque([(root,)])
        seen = set()
        truncated = False
        editable = 0
        controls = []
        while queue and len(seen) < MAX_NODES and len(controls) < MAX_CONTROLS:
            path = queue.popleft()
            ref = path[-1]
            if ref in seen:
                truncated = True
                continue
            seen.add(ref)
            if not same_app(ref, root[0]):
                truncated = True
                continue
            role = self.member(ref, "GetRole")
            if role in SKIP_SUBTREE:
                continue
            states = self.member(ref, "GetState")
            if not visible(states):
                continue
            control = self.controls_for(path, role, states)
            if control is not None:
                handle = secrets.token_urlsafe(12)
                if control.edit:
                    editable += 1
                controls.append({
                    "handle": handle,
                    "role": "text area" if control.edit else BUTTON_ROLES[role],
                    "label": f"Text area {editable}" if control.edit else control.label,
                    "activate": control.action is not None and self.scope != "inspect",
                    "edit": control.edit and self.scope == "edit",
                })
                self.handles[handle] = control
            if has(states, MANAGES_DESCENDANTS) or len(path) >= MAX_DEPTH:
                truncated |= self.prop(ref, ACCESSIBLE, "ChildCount") > 0
                continue
            children, clipped = self.tree_children(ref, MAX_NODES - len(seen) - len(queue))
            truncated |= clipped
            queue.extend((*path, tuple(child)) for child in children)
        self.fresh_until = time.monotonic() + SNAPSHOT_TTL
        return {"ok": True, "controls": controls, "truncated": truncated or bool(queue)}

    def current_control(self, original, root):
        if original.path[0] != root:
            return None
        for ancestor, child in zip(original.path, original.path[1:]):
            role = self.member(child, "GetRole")
            state = self.member(child, "GetState")
            if role in SKIP_SUBTREE or not visible(state):
                return None
            # Check both directions; a recycled path not linked to the selector's
            # current top-level is never a mutation target.
            if tuple(self.prop(child, ACCESSIBLE, "Parent")) != ancestor:
                return None
            index = self.member(child, "GetIndexInParent")
            if index < 0 or tuple(self.member(ancestor, "GetChildAtIndex", "(i)", (index,))) != child:
                return None
        return self.controls_for(original.path, role, state) if len(original.path) > 1 else None

    def replace_text(self, control, root, text):
        ref = control.path[-1]
        # Do not replace a large document; the current contents stay unread.
        if not 0 <= self.prop(ref, TEXT, "CharacterCount") <= MAX_TEXT:
            return {"ok": False, "error": "current field exceeds text replacement limit"}
        self.verify()
        good = self.invoke(ref, EDITABLE_TEXT, "SetTextContents", "(s)", (text,))
        if not good:
            return {"ok": False, "error": "app rejected text replacement"}
        for _ in range(5):
            # Read only after setting input and compare in process. Neither old
            # nor resulting value is sent back to the controller.
            if self.current_control(control, root) != control:
                raise Closed("text target changed during replacement")
            count = self.prop(ref, TEXT, "CharacterCount")
            if count == len(text):
                self.verify()
                actual = self.invoke(ref, TEXT, "GetText", "(ii)", (0, count))
                if actual == text:
                    return {"ok": True, "outcome": "verified"}
            time.sleep(0.025)
        return {"ok": False, "error": "app did not verify the text replacement"}

    def command(self, request):
        self.deadline = time.monotonic() + WORK_BUDGET
        self.verify()
        operation = request.get("op")
        if operation == "inspect" and request.keys() == {"id", "op"}:
            root = self.located_root()
            result = self.inspect(root)
            self.verify()
            return result

        if operation not in ("activate", "replace_text"):
            return {"ok": False, "error": "unsupported command"}
        token = request.get("handle")
        saved = self.handles.get(token) if valid_token(token) else None
        self.handles.clear()
        if saved is None or time.monotonic() >= self.fresh_until:
            return {"ok": False, "error": "stale or unknown control; inspect again"}
        if operation == "activate":
            if request.keys() != {"id", "op", "handle"} or self.scope == "inspect" or saved.action is None:
                return {"ok": False, "error": "activation is outside this grant or control"}
        else:
            data = request.get("text")
            if (request.keys() != {"id", "op", "handle", "text"} or self.scope != "edit"
                    or not saved.edit or not isinstance(data, str) or "\x00" in data
                    or len(data.encode("utf-8")) > MAX_TEXT):
                return {"ok": False, "error": "text replacement is outside this grant or input limit"}

        root = self.located_root()
        if self.current_control(saved, root) != saved:
            return {"ok": False, "error": "control changed; inspect again"}
        self.verify()
        ref = saved.path[-1]
        if operation == "activate":
            index, _ = saved.action
            accepted = self.invoke(ref, ACTION, "DoAction", "(i)", (index,))
            result = {"ok": True, "outcome": "accepted"} if accepted else {
                "ok": False, "error": "app rejected the named action",
            }
        else:
            result = self.replace_text(saved, root, data)
        self.verify()
        return result


def no_duplicates(pairs):
    result = dict(pairs)
    if len(pairs) != len(result):
        raise Closed("duplicate request keys")
    return result


def run():
    session = Session(sys.argv[1:])
    # The Rust panel owns both anonymous pipes and opens the worker only after
    # physical, compositor-bound consent. Never accept direct terminal input.
    if not all(stat.S_ISFIFO(os.fstat(fd).st_mode) for fd in (0, 1)):
        raise Closed("missing private pipes")
    if os.path.basename(os.readlink(f"/proc/{session.parent}/exe")) != "hyprdeck":
        raise Closed("unexpected panel parent")
    while line := sys.stdin.buffer.readline(MAX_REQUEST + 1):
        if len(line) > MAX_REQUEST or not line.endswith(b"\n"):
            raise Closed("oversized or incomplete request")
        request = json.loads(line, object_pairs_hook=no_duplicates)
        if not isinstance(request, dict):
            raise Closed("expected a request object")
        request_id = request.get("id")
        if type(request_id) is not int or not 0 <= request_id < 2**64:
            raise Closed("invalid request id")
        result = session.command(request)
        reply = json.dumps({"id": request_id, **result}, ensure_ascii=False,
                           separators=(",", ":")).encode("utf-8") + b"\n"
        if len(reply) > MAX_REPLY:
            raise Closed("oversized reply")
        sys.stdout.buffer.write(reply)
        sys.stdout.buffer.flush()


try:
    run()
except (GLib.Error, OSError, ValueError, KeyError, TypeError, AttributeError, IndexError, RecursionError):
    # Content and environment errors are intentionally not logged or returned.
    sys.exit(12)

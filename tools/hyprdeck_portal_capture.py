"""XDG ScreenCast window-only capture. No monitor or remembered selection."""
import os
import secrets


class WindowSession:
    PORTAL = "org.freedesktop.portal.Desktop"
    ROOT = "/org/freedesktop/portal/desktop"
    CAST = PORTAL + ".ScreenCast"
    REQUEST = PORTAL + ".Request"

    def __init__(self):
        from gi.repository import Gio, GLib

        self.gio = Gio
        self.glib = GLib
        self.bus = Gio.bus_get_sync(Gio.BusType.SESSION)
        self.session = None
        self.fd = None

    def request(self, method, signature, *values, **options):
        glib, gio = self.glib, self.gio
        token = "req_" + secrets.token_hex(16)
        options["handle_token"] = glib.Variant("s", token)
        sender = self.bus.get_unique_name()[1:].replace(".", "_")
        path = f"{self.ROOT}/request/{sender}/{token}"
        out = []
        loop = glib.MainLoop()

        def response(conn, sender_name, obj, iface, signal, params, userdata):
            out.append(params.unpack())
            loop.quit()

        def timeout():
            loop.quit()
            return False

        subscription = self.bus.signal_subscribe(
            self.PORTAL, self.REQUEST, "Response", path, None,
            gio.DBusSignalFlags.NONE, response
        )
        timer = None
        try:
            (actual_path,) = self.bus.call_sync(
                self.PORTAL, self.ROOT, self.CAST, method,
                glib.Variant(signature, (*values, options)), glib.VariantType("(o)"),
                gio.DBusCallFlags.NONE, 5_000
            ).unpack()
            if actual_path != path:
                self.close_object(actual_path, self.REQUEST)
                raise RuntimeError("Portal returned an unexpected request path.")
            timer = glib.timeout_add_seconds(90, timeout)
            loop.run()
            if not out:
                timer = None  # expired and already removed
                self.close_object(path, self.REQUEST)
                raise RuntimeError("Timed out waiting for the portal.")
            code, result = out[0]
            if code != 0:
                raise RuntimeError("Portal selection was not granted.")
            return result
        finally:
            if timer is not None:
                glib.source_remove(timer)
            self.bus.signal_unsubscribe(subscription)

    @staticmethod
    def window_node(streams):
        if len(streams) != 1 or streams[0][1].get("source_type") != 2:
            raise RuntimeError("Portal did not confirm one window. No monitor is captured.")
        return streams[0][0]

    def open(self):
        gio, glib = self.gio, self.glib
        props = self.bus.call_sync(
            self.PORTAL, self.ROOT, "org.freedesktop.DBus.Properties", "Get",
            glib.Variant("(ss)", (self.CAST, "AvailableSourceTypes")),
            glib.VariantType("(v)"), gio.DBusCallFlags.NONE, 5_000
        ).unpack()
        if not props[0] & 2:
            raise RuntimeError("The portal does not offer individual window sharing.")
        token = "win_" + secrets.token_hex(16)
        session = self.request("CreateSession", "(a{sv})", session_handle_token=glib.Variant("s", token))
        self.session = session["session_handle"]
        self.request("SelectSources", "(oa{sv})", self.session,
                     types=glib.Variant("u", 2), cursor_mode=glib.Variant("u", 1),
                     multiple=glib.Variant("b", False))
        streams = self.request("Start", "(osa{sv})", self.session, "")["streams"]
        node = self.window_node(streams)
        reply, fds = self.bus.call_with_unix_fd_list_sync(
            self.PORTAL, self.ROOT, self.CAST, "OpenPipeWireRemote",
            glib.Variant("(oa{sv})", (self.session, {})), glib.VariantType("(h)"),
            gio.DBusCallFlags.NONE, 5_000, None, None
        )
        self.fd = fds.get(reply.unpack()[0])
        return self.fd, node

    def close_object(self, path, iface):
        try:
            self.bus.call_sync(self.PORTAL, path, iface, "Close", None, None,
                               self.gio.DBusCallFlags.NONE, 1_000)
        except self.glib.Error:
            pass

    def close(self):
        if self.fd is not None:
            os.close(self.fd)
            self.fd = None
        if self.session is not None:
            self.close_object(self.session, self.PORTAL + ".Session")
            self.session = None

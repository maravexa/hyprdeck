"""Disposable GTK app for the private compositor acceptance fixture."""
import os
from gi import require_version

require_version("Gtk", "3.0")
from gi.repository import Gtk, Gdk, GLib

assert Gdk.Display.get_default().get_name() == "hyprdeck-background"
window = Gtk.Window(title="HyprDeck handoff fixture")
button = Gtk.Button(label="Verify named action")
window.add(button)
window.connect("destroy", Gtk.main_quit)

def apply_action(_button):
    assert window.get_mapped() and window.get_frame_clock() is not None
    with open(os.environ["HYPRDECK_FIXTURE_RECEIPT"], "x", encoding="utf-8") as receipt:
        receipt.write("GTK clicked signal delivered\n")

button.connect("clicked", apply_action)
window.show_all()
GLib.timeout_add_seconds(20, Gtk.main_quit)
Gtk.main()

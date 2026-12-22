"""Tells the app which mode the desktop has: `portal.py light` or `portal.py dark`."""

import sys

from gi.repository import Gio, GLib

XML = """<node><interface name="org.freedesktop.portal.Settings">
<method name="Read"><arg type="s" direction="in"/><arg type="s" direction="in"/><arg type="v" direction="out"/></method>
<method name="ReadOne"><arg type="s" direction="in"/><arg type="s" direction="in"/><arg type="v" direction="out"/></method>
</interface></node>"""
MODE = GLib.Variant("u", 1 if sys.argv[1] == "dark" else 2)


def answer(_connection, _sender, _path, _interface, method, args, call):
    if args.unpack()[1] != "color-scheme":
        call.return_dbus_error("org.freedesktop.portal.Error.NotFound", "Not found")
        return
    value = GLib.Variant("v", MODE) if method == "Read" else MODE
    call.return_value(GLib.Variant("(v)", (value,)))


def start(connection, _name):
    interface = Gio.DBusNodeInfo.new_for_xml(XML).interfaces[0]
    connection.register_object("/org/freedesktop/portal/desktop", interface, answer, None, None)


NAME = "org.freedesktop.portal.Desktop"
Gio.bus_own_name(Gio.BusType.SESSION, NAME, Gio.BusNameOwnerFlags.NONE, start, None, None)
GLib.MainLoop().run()

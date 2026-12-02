#!/usr/bin/env python3
"""ScreenSaver D-Bus idle mock: owns org.freedesktop.ScreenSaver on the
session bus and answers GetSessionIdleTime with 3600 s, so SlackMem's
PSD idle gate (≥900 s) opens for background scans in the QA sandbox.

Run with the sysroot python3 (pygobject + gio from the GTK sysroot).
"""
import sys

import gi

gi.require_version("Gio", "2.0")
from gi.repository import Gio, GLib

XML = """
<node>
  <interface name="org.freedesktop.ScreenSaver">
    <method name="GetSessionIdleTime">
      <arg direction="out" type="u" name="seconds"/>
    </method>
    <method name="GetActiveTime">
      <arg direction="out" type="u" name="seconds"/>
    </method>
  </interface>
</node>
"""


def method_call(connection, sender, path, iface, method, params, invocation):
    if method in ("GetSessionIdleTime", "GetActiveTime"):
        invocation.return_value(GLib.Variant("(u)", (3600,)))
    else:
        invocation.return_error_value(
            GLib.Variant("(suss)", (
                "org.freedesktop.DBus.Error.UnknownMethod",
                0, path, iface, "no such method")))
    return True


def main():
    loop = GLib.MainLoop()
    session = Gio.bus_get_sync(Gio.BusType.SESSION, None)
    node = Gio.DBusNodeInfo.new_for_xml(XML)
    session.register_object(
        "/org/freedesktop/ScreenSaver",
        node.interfaces[0],
        method_call,
        None,
    )
    owner_id = session.bus_own_name(
        Gio.BusType.SESSION,
        "org.freedesktop.ScreenSaver",
        Gio.BusNameOwnerFlags.REPLACE,
        None, None, None,
    )
    print("IDLE-MOCK-UP owner=%d" % owner_id, flush=True)
    try:
        loop.run()
    except KeyboardInterrupt:
        pass


if __name__ == "__main__":
    main()

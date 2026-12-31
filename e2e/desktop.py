"""Stands in for the desktop: `notifications` shows them, `close <title>` closes a window,
`escape <title>` presses that key in it, `panel` prints the title of the app's icon and `panel click` clicks it."""

import ctypes
import json
import sys


def notifications():
    """Prints each notification as a line of JSON; a line on stdin clicks the one with that ID."""
    from gi.repository import Gio, GLib

    node = Gio.DBusNodeInfo.new_for_xml(
        """<node><interface name="org.freedesktop.Notifications">
        <method name="GetCapabilities"><arg type="as" direction="out"/></method>
        <method name="Notify"><arg type="s" direction="in"/><arg type="u" direction="in"/><arg type="s" direction="in"/>
        <arg type="s" direction="in"/><arg type="s" direction="in"/><arg type="as" direction="in"/>
        <arg type="a{sv}" direction="in"/><arg type="i" direction="in"/><arg type="u" direction="out"/></method>
        <method name="CloseNotification"><arg type="u" direction="in"/></method>
        <method name="GetServerInformation"><arg type="s" direction="out"/><arg type="s" direction="out"/>
        <arg type="s" direction="out"/><arg type="s" direction="out"/></method>
        <signal name="ActionInvoked"><arg type="u"/><arg type="s"/></signal>
        <signal name="NotificationClosed"><arg type="u"/><arg type="u"/></signal>
        </interface></node>"""
    )
    path, interface = "/org/freedesktop/Notifications", "org.freedesktop.Notifications"
    loop, shown = GLib.MainLoop(), []

    def call(bus, _sender, _path, _interface, method, args, answer):
        if method == "GetCapabilities":
            answer.return_value(GLib.Variant("(as)", (["actions", "body", "body-markup"],)))
        elif method == "GetServerInformation":
            answer.return_value(GLib.Variant("(ssss)", ("test", "test", "1", "1.2")))
        elif method == "Notify":
            _, _, _, title, body, *_ = args.unpack()
            shown.append(title)
            answer.return_value(GLib.Variant("(u)", (len(shown),)))
            print(json.dumps({"id": len(shown), "title": title, "body": body}), flush=True)
        else:
            answer.return_value(None)

    def click(_channel, _condition, bus):
        line = sys.stdin.readline()
        if not line:
            loop.quit()
            return False
        number = int(line)
        bus.emit_signal(None, path, interface, "ActionInvoked", GLib.Variant("(us)", (number, "default")))
        bus.emit_signal(None, path, interface, "NotificationClosed", GLib.Variant("(uu)", (number, 2)))
        return True

    def ready(bus, _name):
        bus.register_object(path, node.interfaces[0], call, None, None)
        GLib.io_add_watch(sys.stdin.fileno(), GLib.IO_IN | GLib.IO_HUP, click, bus)

    named = lambda *_: print("ready", flush=True)
    Gio.bus_own_name(Gio.BusType.SESSION, interface, Gio.BusNameOwnerFlags.NONE, ready, named, lambda *_: loop.quit())
    loop.run()


def close(title, key=None):
    """Asks a window to close, as its close button does: WebDriver destroys it instead. With `key`,
    presses that instead: WebDriver gives keys to the page, past the window."""
    x = ctypes.CDLL("libX11.so.6")
    window, pointer = ctypes.c_ulong, ctypes.c_void_p
    x.XOpenDisplay.restype = pointer
    x.XDefaultRootWindow.argtypes, x.XDefaultRootWindow.restype = [pointer], window
    x.XInternAtom.argtypes, x.XInternAtom.restype = [pointer, ctypes.c_char_p, ctypes.c_int], window
    x.XFetchName.argtypes = [pointer, window, ctypes.POINTER(ctypes.c_char_p)]
    x.XQueryTree.argtypes = [pointer, window, *[pointer] * 4]
    x.XGetWMProtocols.argtypes = [pointer, window, pointer, pointer]
    x.XSendEvent.argtypes = [pointer, window, ctypes.c_int, ctypes.c_long, pointer]
    x.XSetInputFocus.argtypes = [pointer, window, ctypes.c_int, ctypes.c_ulong]
    x.XSync.argtypes = [pointer, ctypes.c_int]
    x.XCloseDisplay.argtypes = [pointer]

    class Message(ctypes.Structure):
        _fields_ = [
            ("type", ctypes.c_int), ("serial", window), ("send_event", ctypes.c_int), ("display", pointer),
            ("window", window), ("message_type", window), ("format", ctypes.c_int), ("data", ctypes.c_long * 5),
            ("rest", ctypes.c_long * 24),
        ]  # fmt: skip

    display = x.XOpenDisplay(None)
    root, parent, children, count = window(), window(), ctypes.POINTER(window)(), ctypes.c_uint()
    x.XQueryTree(display, x.XDefaultRootWindow(display), *map(ctypes.byref, (root, parent, children, count)))
    closed = 0
    for child in children[: count.value]:
        name, protocols, number = ctypes.c_char_p(), ctypes.POINTER(window)(), ctypes.c_int()
        x.XFetchName(display, child, ctypes.byref(name))
        # Toolkits keep hidden windows with the app's name, which take no such message.
        takes = x.XGetWMProtocols(display, child, ctypes.byref(protocols), ctypes.byref(number))
        if name.value == title.encode() and takes and key:
            x.XSetInputFocus(display, child, 2, 0)
            x.XSync(display, 0)
            xdo = ctypes.CDLL("libxdo.so.3")
            xdo.xdo_new.argtypes, xdo.xdo_new.restype = [ctypes.c_char_p], pointer
            xdo.xdo_send_keysequence_window.argtypes = [pointer, window, ctypes.c_char_p, ctypes.c_uint]
            # Window 0 is whichever has the focus, and the only way to send what counts as a real key.
            closed += xdo.xdo_send_keysequence_window(xdo.xdo_new(None), 0, key, 0) == 0
        elif name.value == title.encode() and takes:
            kind, delete = (x.XInternAtom(display, a, 0) for a in (b"WM_PROTOCOLS", b"WM_DELETE_WINDOW"))
            message = Message(type=33, window=child, message_type=kind, format=32)
            message.data[0] = delete
            x.XSendEvent(display, child, 0, 0, ctypes.byref(message))
            closed += 1
    x.XCloseDisplay(display)
    sys.exit(0 if closed else f"no window {title}")


def panel(action=None):
    """Talks to the icon as a panel does, over D-Bus."""
    from gi.repository import Gio, GLib

    bus = Gio.bus_get_sync(Gio.BusType.SESSION)

    def call(name, path, interface, method, *args):
        return bus.call_sync(name, path, interface, method, *args, None, Gio.DBusCallFlags.NONE, 5000, None).unpack()[0:1]

    dbus = ("org.freedesktop.DBus", "/", "org.freedesktop.DBus")
    icon = next(n for n in call(*dbus, "ListNames", None)[0] if n.startswith("org.kde.StatusNotifierItem-"))
    item, path = "org.kde.StatusNotifierItem", "/StatusNotifierItem"
    if action == "click":
        call(icon, path, item, "Activate", GLib.Variant("(ii)", (0, 0)))
        return
    get = lambda name: call(icon, path, "org.freedesktop.DBus.Properties", "Get", GLib.Variant("(ss)", (item, name)))[0]
    width, height, data = get("IconPixmap")[0]
    print(json.dumps({"title": get("Title"), "menuOnly": get("ItemIsMenu"), "width": width, "height": height, "argb": bytes(data).hex()}))


if __name__ == "__main__":
    {"notifications": notifications, "close": close, "escape": lambda title: close(title, b"Escape"), "panel": panel}[sys.argv[1]](*sys.argv[2:])

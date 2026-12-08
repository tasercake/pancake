#!/usr/bin/env python3
"""Exercise the installed desktop's public AT-SPI tree in a private X11 session."""

from pathlib import Path
import os
import subprocess
import sys
import tempfile

import gi

gi.require_version("Atspi", "2.0")
from gi.repository import Atspi, GLib


def children(node):
    return (node.get_child_at_index(index) for index in range(node.get_child_count()))


def descendants(node):
    for child in children(node):
        if child is not None:
            yield child
            yield from descendants(child)


class Desktop:
    """Wait for announcements from the accessibility bus and send ordinary keys."""

    def __init__(self, pid):
        self.pid = pid
        self.root = Atspi.get_desktop(0)
        self.listener = Atspi.EventListener.new(self.changed)
        self.advance = None
        for event in ("object:children-changed", "object:state-changed",
                      "object:property-change", "object:text-changed", "window"):
            if not self.listener.register(event):
                raise RuntimeError(f"Could not observe {event}")

    def changed(self, _event, _data=None):
        if self.advance is not None:
            GLib.idle_add(self.advance)

    def app(self):
        return next((node for node in children(self.root)
                     if node is not None and node.get_process_id() == self.pid), None)

    def control(self, identity):
        app = self.app()
        if app is None:
            return None
        return next((node for node in descendants(app)
                     if node.get_accessible_id() == identity), None)

    def wait(self, condition, description):
        """Resolve immediately or on an AT-SPI event, with a diagnostic deadline."""
        result = None
        loop = GLib.MainLoop()

        def advance():
            nonlocal result
            if self.advance is not None:
                result = condition()
                if result:
                    loop.quit()
            return GLib.SOURCE_REMOVE

        def expired():
            loop.quit()
            return GLib.SOURCE_CONTINUE

        self.advance = advance
        deadline = GLib.timeout_add_seconds(12, expired)
        try:
            advance()
            if not result:
                loop.run()
        finally:
            self.advance = None
            GLib.source_remove(deadline)
        if not result:
            raise RuntimeError(f"Did not observe {description}")
        return result

    def entry(self, identity, role, name):
        node = self.wait(lambda: self.control(identity), name)
        if node.get_role() != role or node.get_name() != name:
            raise RuntimeError(f"{identity} exposes {node.get_role_name()} {node.get_name()!r}")
        return node

    def key(self, *keys):
        subprocess.run(["xdotool", "key", *keys], check=True)

    def focused(self, identity):
        node = self.control(identity)
        return node is not None and node.get_state_set().contains(Atspi.StateType.FOCUSED)


def verify(pid):
    role = Atspi.Role
    desktop = Desktop(pid)
    opened = desktop.entry("import.files", role.PUSH_BUTTON, "Open files…")
    window = subprocess.check_output(["xdotool", "search", "--pid", str(pid), "--name",
                                     "^Pancake Stacker$"], text=True).splitlines()[0]
    subprocess.run(["xdotool", "windowfocus", "--sync", window], check=True)
    desktop.entry("stack.start", role.PUSH_BUTTON, "Start stack")
    method = desktop.entry("stack.method", role.COMBO_BOX, "Stack method")
    if not method.get_state_set().contains(Atspi.StateType.ENABLED):
        raise RuntimeError("Stack method should be available")
    if not opened.grab_focus():
        raise RuntimeError("Open files should accept accessibility focus")
    desktop.wait(lambda: desktop.focused("import.files"), "focus on Open files")
    desktop.key("Tab")
    desktop.wait(lambda: desktop.focused("toolbar.import.folder"), "Tab to Open folder")
    desktop.key("Shift+Tab", "Shift+Tab")
    desktop.wait(lambda: desktop.focused("file.menu"), "Shift+Tab to File")
    desktop.key("Return")
    desktop.entry("recipe.open", role.PUSH_BUTTON, "Open stack recipe…")
    desktop.key("Escape")
    desktop.wait(lambda: not desktop.control("recipe.open") and desktop.focused("file.menu"),
                 "Escape to dismiss File and restore its focus")
    print("AT-SPI roles, names, keyboard navigation, and focus restoration passed.")


def main():
    if len(sys.argv) != 2:
        raise SystemExit("Pass the built pancake-gui binary")
    binary = Path(sys.argv[1]).resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix="pancake-accessibility-") as profile:
        subprocess.run(
            ["gdbus", "call", "--session", "--dest", "org.a11y.Bus",
             "--object-path", "/org/a11y/bus", "--method",
             "org.freedesktop.DBus.Properties.Set", "org.a11y.Status",
             "IsEnabled", "<true>"],
            check=True, stdout=subprocess.DEVNULL,
        )
        Atspi.init()
        fixtures = Path(__file__).resolve().parents[2] / "assets" / "quickstart"
        app = subprocess.Popen([binary, fixtures / "focus-near.png", fixtures / "focus-far.png"],
                               env=os.environ | {"PANCAKE_STATE_DIR": profile,
                                                 "SLINT_BACKEND": "winit-software",
                                                 "GDK_BACKEND": "x11"})
        try:
            verify(app.pid)
        finally:
            app.terminate()
            app.wait(timeout=10)


if __name__ == "__main__":
    main()
